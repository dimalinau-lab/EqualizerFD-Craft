//! Embedded HTTP and API Server for ResonaDSP Studio
//! Standard library only - zero external web dependencies

use crate::devices;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

const INDEX_HTML: &str = include_str!("../../../web/index.html");
const STYLE_CSS: &str = include_str!("../../../web/style.css");
const APP_JS: &str = include_str!("../../../web/app.js");
const I18N_JS: &str = include_str!("../../../web/i18n.js");
const LOCALE_RU: &str = include_str!("../../../web/locales/ru.json");
const LOCALE_EN: &str = include_str!("../../../web/locales/en.json");
const MANIFEST_JSON: &str = include_str!("../../../web/manifest.json");
const FAVICON_ICO: &[u8] = include_bytes!("../../../web/favicon.ico");
const ICON_PNG: &[u8] = include_bytes!("../../../web/icon.png");
const ICON_192_PNG: &[u8] = include_bytes!("../../../web/icon-192.png");
const APPLE_TOUCH_ICON_PNG: &[u8] = include_bytes!("../../../web/apple-touch-icon.png");

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct AppSettings {
    #[serde(default)]
    pub monitor_active: bool,
    #[serde(default)]
    pub monitor_capture: String,
    #[serde(default = "default_monitor_render")]
    pub monitor_render: String,
    #[serde(default = "default_monitor_vol")]
    pub monitor_volume: f32,
    #[serde(default)]
    pub stream_capture: String,
    #[serde(default)]
    pub stream_render: String,
    #[serde(default = "default_language")]
    pub language: String,
}

fn default_monitor_render() -> String {
    "default".to_string()
}

fn default_monitor_vol() -> f32 {
    0.8
}

fn default_language() -> String {
    "ru".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            monitor_active: false,
            monitor_capture: String::new(),
            monitor_render: default_monitor_render(),
            monitor_volume: default_monitor_vol(),
            stream_capture: String::new(),
            stream_render: String::new(),
            language: default_language(),
        }
    }
}

pub fn current_language() -> String {
    let lang = load_app_settings().language;
    if lang.eq_ignore_ascii_case("en") {
        "en".to_string()
    } else {
        "ru".to_string()
    }
}

pub fn get_backups_dir() -> std::path::PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let dir = std::path::PathBuf::from(local).join("EqualizerFDCraft").join("backups");
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    let dir = std::path::PathBuf::from("backups");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn config_named_candidates(clean_name: &str) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            paths.push(dir.join(clean_name));
        }
    }
    paths.push(std::path::PathBuf::from(clean_name));
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        paths.push(std::path::PathBuf::from(local).join("EqualizerFDCraft").join(clean_name));
    }
    paths.push(std::path::PathBuf::from(r"C:\Program Files\EqualizerAPO\config").join(clean_name));
    paths
}

fn config_search_candidates() -> Vec<std::path::PathBuf> {
    config_named_candidates("config.txt")
}

fn read_config_file(clean_name: &str, raw_requested: &str) -> String {
    for p in config_named_candidates(clean_name) {
        if let Ok(txt) = std::fs::read_to_string(&p) {
            return txt;
        }
    }
    std::fs::read_to_string(raw_requested).unwrap_or_default()
}

fn write_config_to_app_locations(clean_name: &str, content: &str) -> (bool, Option<String>) {
    let mut any_saved = false;
    let mut apo_saved = false;
    let mut apo_err = None;

    // 1. Write to executable directory (portable / installed folder if writable)
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if std::fs::write(dir.join(clean_name), content).is_ok() {
                any_saved = true;
            }
        }
    }
    // 2. Write to current working directory
    if std::fs::write(clean_name, content).is_ok() {
        any_saved = true;
    }
    // 3. Write to %LOCALAPPDATA%\EqualizerFDCraft\ (always writable without admin)
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let dir = std::path::PathBuf::from(local).join("EqualizerFDCraft");
        let _ = std::fs::create_dir_all(&dir);
        if std::fs::write(dir.join(clean_name), content).is_ok() {
            any_saved = true;
        }
    }
    // 4. Write to Equalizer APO system config directory
    let apo_path = std::path::PathBuf::from(r"C:\Program Files\EqualizerAPO\config").join(clean_name);
    match std::fs::write(&apo_path, content) {
        Ok(_) => {
            apo_saved = true;
        }
        Err(e) => {
            apo_err = Some(e.to_string());
        }
    }
    let _ = any_saved;
    (apo_saved, apo_err)
}

fn load_active_config_text() -> Option<String> {
    for path in config_search_candidates() {
        if let Ok(txt) = std::fs::read_to_string(&path) {
            return Some(txt);
        }
    }
    None
}

fn extract_device_from_config(cfg_txt: &str) -> Option<String> {
    let expanded = eq_apo_core::ConfigFile::expand_includes(cfg_txt, 0);
    for line in expanded.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Device:") {
            if let (Some(open), Some(close)) = (trimmed.find('{'), trimmed.find('}')) {
                if close > open {
                    return Some(trimmed[open..=close].to_string());
                }
            }
            let rest = trimmed["Device:".len()..].trim().trim_matches('"').trim();
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    None
}

fn resolve_stream_devices(settings: &AppSettings) -> (String, String) {
    let cap = if !settings.stream_capture.trim().is_empty() {
        settings.stream_capture.trim().to_string()
    } else if let Some(dev) = load_active_config_text().and_then(|t| extract_device_from_config(&t)) {
        dev
    } else if !settings.monitor_capture.trim().is_empty() {
        settings.monitor_capture.trim().to_string()
    } else {
        "fifine".to_string()
    };

    let ren = if !settings.stream_render.trim().is_empty() {
        settings.stream_render.trim().to_string()
    } else {
        "cable".to_string()
    };

    (cap, ren)
}

fn resolve_monitor_capture(settings: &AppSettings) -> String {
    if !settings.monitor_capture.trim().is_empty() {
        return settings.monitor_capture.trim().to_string();
    }
    if let Some(dev) = load_active_config_text().and_then(|t| extract_device_from_config(&t)) {
        return dev;
    }
    if !settings.stream_capture.trim().is_empty() {
        return settings.stream_capture.trim().to_string();
    }
    "fifine".to_string()
}

pub fn stop_all_audio_streams() {
    if let Ok(mut lock) = STREAM_CONTROLLER.lock() {
        if let Some(ref mut ctrl) = *lock {
            ctrl.stop();
        }
    }
    if let Ok(mut lock) = MONITOR_CONTROLLER.lock() {
        if let Some(ref mut ctrl) = *lock {
            ctrl.stop();
        }
    }
}

pub fn get_settings_path() -> std::path::PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let dir = std::path::PathBuf::from(local).join("EqualizerFDCraft");
        let _ = std::fs::create_dir_all(&dir);
        return dir.join("settings.json");
    }
    std::path::PathBuf::from("settings.json")
}

static CACHED_APP_SETTINGS: Mutex<Option<AppSettings>> = Mutex::new(None);

pub fn load_app_settings() -> AppSettings {
    if let Ok(guard) = CACHED_APP_SETTINGS.lock() {
        if let Some(ref cached) = *guard {
            return cached.clone();
        }
    }

    let p = get_settings_path();
    let loaded = std::fs::read_to_string(&p)
        .ok()
        .and_then(|txt| serde_json::from_str::<AppSettings>(&txt).ok())
        .or_else(|| {
            std::fs::read_to_string("settings.json")
                .ok()
                .and_then(|txt| serde_json::from_str::<AppSettings>(&txt).ok())
        })
        .unwrap_or_default();

    if let Ok(mut guard) = CACHED_APP_SETTINGS.lock() {
        *guard = Some(loaded.clone());
    }
    loaded
}

pub fn save_app_settings(s: &AppSettings) {
    if let Ok(mut guard) = CACHED_APP_SETTINGS.lock() {
        *guard = Some(s.clone());
    }
    let p = get_settings_path();
    if let Ok(txt) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(&p, &txt);
    }
}

static CACHED_DEVICES: Mutex<Option<(Instant, String)>> = Mutex::new(None);
pub static STREAM_CONTROLLER: Mutex<Option<eq_apo_device::stream::StreamController>> = Mutex::new(None);
pub static MONITOR_CONTROLLER: Mutex<Option<eq_apo_device::stream::StreamController>> = Mutex::new(None);
static MONITOR_TARGET: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));
pub static WIZARD_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn invalidate_device_cache() {
    if let Ok(mut lock) = CACHED_DEVICES.lock() {
        *lock = None;
    }
}

pub fn is_monitor_active() -> bool {
    if let Ok(lock) = MONITOR_CONTROLLER.lock() {
        if let Some(ref ctrl) = *lock {
            return ctrl.is_active();
        }
    }
    false
}

pub fn is_stream_active() -> bool {
    if let Ok(lock) = STREAM_CONTROLLER.lock() {
        if let Some(ref ctrl) = *lock {
            return ctrl.is_active();
        }
    }
    false
}

pub fn is_server_alive(port: u16) -> bool {
    if let Ok(mut stream) = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(300),
    ) {
        use std::io::Write;
        let _ = stream.write_all(b"GET /api/status HTTP/1.0\r\n\r\n");
        return true;
    }
    false
}

pub fn toggle_stream() -> bool {
    if let Ok(mut lock) = STREAM_CONTROLLER.lock() {
        if lock.is_none() {
            *lock = Some(eq_apo_device::stream::StreamController::new_primary());
        }
        if let Some(ref mut ctrl) = *lock {
            if ctrl.is_active() {
                ctrl.stop();
                return false;
            } else {
                let settings = load_app_settings();
                let (cap, ren) = resolve_stream_devices(&settings);
                return ctrl.start(cap, ren).is_ok();
            }
        }
    }
    false
}

pub fn restart_stream_bridge() {
    println!("[ResonaDSP Stream Bridge] Performing scheduled restart of WASAPI stream bridge...");
    let settings = load_app_settings();
    let (cap, ren) = resolve_stream_devices(&settings);
    if let Ok(mut lock) = STREAM_CONTROLLER.lock() {
        if let Some(ref mut ctrl) = *lock {
            ctrl.stop();
        }
        let mut ctrl = eq_apo_device::stream::StreamController::new_primary();
        match ctrl.start(cap, ren) {
            Ok(_) => {
                println!("[ResonaDSP Stream Bridge] WASAPI stream bridge successfully re-established!");
                *lock = Some(ctrl);
            }
            Err(e) => {
                eprintln!("[ResonaDSP Stream Bridge] Failed to restart audio bridge: {:?}", e);
            }
        }
    }
}

pub fn start_embedded_server(port: u16) -> Result<(), String> {
    let mut listener = None;
    for attempt in 1..=40 {
        let bind_res = (|| -> Result<TcpListener, std::io::Error> {
            let addr: std::net::SocketAddr = format!("127.0.0.1:{}", port).parse().unwrap();
            let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None)?;
            let _ = socket.set_reuse_address(true);
            socket.bind(&addr.into())?;
            socket.listen(128)?;
            Ok(socket.into())
        })();

        match bind_res {
            Ok(l) => {
                listener = Some(l);
                break;
            }
            Err(e) => {
                eprintln!("[ResonaDSP Server] Port {} not ready (attempt {}/40: {:?}), retrying in 200ms...", port, attempt, e);
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    let listener = listener.ok_or_else(|| format!("Failed to bind to port {} after 40 attempts", port))?;

    println!("===========================================================");
    println!("  Equalizer FD CRAFT Configuration Studio is LIVE!");
    println!("  Local Studio:  http://127.0.0.1:{}", port);
    println!("===========================================================");

    // Start HTTP accept loop immediately so browser requests never wait on audio init
    thread::spawn(move || {
        for stream in listener.incoming() {
            if let Ok(stream) = stream {
                thread::spawn(|| handle_client(stream));
            }
        }
    });

    // Background thread: seed shared memory, start WASAPI stream bridge, and restore monitoring
    thread::spawn(|| {
        if let Some(txt) = load_active_config_text() {
            sync_config_to_shared_mem(&txt);
        }

        let saved_settings = load_app_settings();
        let (stream_cap, stream_ren) = resolve_stream_devices(&saved_settings);

        let mut ctrl = eq_apo_device::stream::StreamController::new_primary();
        match ctrl.start_deferred(stream_cap.clone(), stream_ren.clone()) {
            Ok(_) => {
                println!("[ResonaDSP Stream Bridge] Real-time audio bridge ({} -> {}) is ACTIVE!", stream_cap, stream_ren);
                if let Ok(mut lock) = STREAM_CONTROLLER.lock() {
                    *lock = Some(ctrl);
                }
            }
            Err(e) => {
                println!("[ResonaDSP Stream Bridge] Info: Auto-bridge deferred: {:?}", e);
            }
        }

        // Auto-restore saved headphone direct monitoring (sidetone)
        if let Ok(mut t_lock) = MONITOR_TARGET.lock() {
            *t_lock = (saved_settings.monitor_capture.clone(), saved_settings.monitor_render.clone());
        }
        if saved_settings.monitor_active && !saved_settings.monitor_render.is_empty() {
            let cap = resolve_monitor_capture(&saved_settings);
            let ren = saved_settings.monitor_render.clone();
            let vol = saved_settings.monitor_volume;

            let mut mon_ctrl = eq_apo_device::stream::StreamController::new();
            mon_ctrl.set_volume(vol);
            match mon_ctrl.start_deferred(cap.clone(), ren.clone()) {
                Ok(_) => {
                    println!("[ResonaDSP Monitor] Restored active direct monitoring ({} -> {}) at volume {:.0}%!", cap, ren, vol * 100.0);
                    if let Ok(mut lock) = MONITOR_CONTROLLER.lock() {
                        *lock = Some(mon_ctrl);
                    }
                    if let Ok(mut t_lock) = MONITOR_TARGET.lock() {
                        *t_lock = (cap, ren);
                    }
                }
                Err(e) => {
                    println!("[ResonaDSP Monitor] Direct monitor auto-restore deferred: {:?}", e);
                }
            }
        }
    });

    Ok(())
}

struct SendSharedMem(resona_apo::SharedMemoryHandle);
unsafe impl Send for SendSharedMem {}

static CACHED_LIVE_SHM: Mutex<Option<SendSharedMem>> = Mutex::new(None);

#[derive(Clone)]
struct CachedAsset {
    modified: Option<SystemTime>,
    checked_at: Instant,
    bytes: Vec<u8>,
    etag: String,
}

static STATIC_ASSET_CACHE: OnceLock<Mutex<HashMap<&'static str, CachedAsset>>> = OnceLock::new();

fn compute_etag(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("\"{:x}-{:x}\"", bytes.len(), hash)
}

fn static_asset_spec(path: &str) -> Option<(&'static str, &'static [u8], &'static str, bool)> {
    match path {
        "/" | "/index.html" => Some(("web/index.html", INDEX_HTML.as_bytes(), "text/html; charset=utf-8", false)),
        "/style.css" => Some(("web/style.css", STYLE_CSS.as_bytes(), "text/css; charset=utf-8", false)),
        "/app.js" => Some(("web/app.js", APP_JS.as_bytes(), "application/javascript; charset=utf-8", false)),
        "/i18n.js" => Some(("web/i18n.js", I18N_JS.as_bytes(), "application/javascript; charset=utf-8", false)),
        "/locales/ru.json" => Some(("web/locales/ru.json", LOCALE_RU.as_bytes(), "application/json; charset=utf-8", false)),
        "/locales/en.json" => Some(("web/locales/en.json", LOCALE_EN.as_bytes(), "application/json; charset=utf-8", false)),
        "/favicon.ico" => Some(("web/favicon.ico", FAVICON_ICO, "image/x-icon", true)),
        "/icon.png" => Some(("web/icon.png", ICON_PNG, "image/png", true)),
        "/icon-192.png" => Some(("web/icon-192.png", ICON_192_PNG, "image/png", true)),
        "/apple-touch-icon.png" => Some(("web/apple-touch-icon.png", APPLE_TOUCH_ICON_PNG, "image/png", true)),
        "/manifest.json" => Some(("web/manifest.json", MANIFEST_JSON.as_bytes(), "application/manifest+json; charset=utf-8", true)),
        _ => None,
    }
}

fn get_cached_static_asset(disk_path: &'static str, fallback: &'static [u8]) -> CachedAsset {
    let now = Instant::now();
    let cache = STATIC_ASSET_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(entry) = guard.get(disk_path) {
            if now.duration_since(entry.checked_at) < Duration::from_secs(2) {
                return entry.clone();
            }
        }
    }

    let disk_mod = std::fs::metadata(disk_path).and_then(|m| m.modified()).ok();
    if let Ok(mut guard) = cache.lock() {
        if let Some(entry) = guard.get_mut(disk_path) {
            if entry.modified == disk_mod {
                entry.checked_at = now;
                return entry.clone();
            }
        }
    }

    let bytes = std::fs::read(disk_path).unwrap_or_else(|_| fallback.to_vec());
    let etag = compute_etag(&bytes);
    let asset = CachedAsset {
        modified: disk_mod,
        checked_at: now,
        bytes,
        etag,
    };
    if let Ok(mut guard) = cache.lock() {
        guard.insert(disk_path, asset.clone());
    }
    asset
}

fn find_header_end(buf: &[u8]) -> Option<(usize, usize)> {
    let len = buf.len();
    for i in 0..len {
        if buf[i] == b'\r' && i + 4 <= len && &buf[i..i + 4] == b"\r\n\r\n" {
            return Some((i, 4));
        }
        if buf[i] == b'\n' && i + 2 <= len && buf[i + 1] == b'\n' {
            return Some((i, 2));
        }
    }
    None
}

struct HttpStream<'a> {
    inner: &'a mut TcpStream,
    keep_alive: bool,
}

fn handle_client(mut tcp_stream: TcpStream) {
    let _ = tcp_stream.set_nodelay(true);
    let _ = tcp_stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = tcp_stream.set_write_timeout(Some(Duration::from_millis(2500)));

    let mut req_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut temp = [0u8; 4096];

    loop {
        let mut header_end_pos = None;
        let mut sep_len = 0usize;
        let mut content_length = 0usize;

        loop {
            if header_end_pos.is_none() {
                if let Some((pos, sl)) = find_header_end(&req_buf) {
                    header_end_pos = Some(pos);
                    sep_len = sl;
                    let header_str = std::str::from_utf8(&req_buf[..pos]).unwrap_or("");
                    for line in header_str.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_length = v.trim().parse::<usize>().unwrap_or(0);
                            }
                        }
                    }
                }
            }

            if let Some(pos) = header_end_pos {
                let body_start = pos + sep_len;
                if req_buf.len() >= body_start + content_length {
                    break;
                }
            }

            match tcp_stream.read(&mut temp) {
                Ok(0) | Err(_) => {
                    header_end_pos = None;
                    break;
                }
                Ok(n) => req_buf.extend_from_slice(&temp[..n]),
            }
        }

        let Some(header_end) = header_end_pos else {
            break;
        };
        let body_start = header_end + sep_len;
        let msg_end = (body_start + content_length).min(req_buf.len());

        let (method, raw_path, path, keep_alive, req_etag_eq) = {
            let req_headers = std::str::from_utf8(&req_buf[..header_end]).unwrap_or("");
            let mut lines = req_headers.lines();
            let first_line = lines.next().unwrap_or("");
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let raw_path = parts.next().unwrap_or("");
            let http_ver = parts.next().unwrap_or("HTTP/1.1");

            let mut conn_close = false;
            let mut etag_opt: Option<&str> = None;
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim();
                    let val = v.trim();
                    if key.eq_ignore_ascii_case("connection") && val.eq_ignore_ascii_case("close") {
                        conn_close = true;
                    } else if key.eq_ignore_ascii_case("if-none-match") {
                        etag_opt = Some(val);
                    }
                }
            }

            if method.is_empty() || raw_path.is_empty() {
                req_buf.drain(..msg_end);
                break;
            }

            let path = raw_path.split('?').next().unwrap_or(raw_path);
            let force_close = path == "/api/exit" || path == "/api/app/quit" || path == "/api/window/close";
            let keep_alive = http_ver.eq_ignore_ascii_case("HTTP/1.1") && !conn_close && !force_close;

            let static_handled = if (method == "GET" || method == "HEAD") && static_asset_spec(path).is_some() {
                let (disk_path, fallback, content_type, immutable) = static_asset_spec(path).unwrap();
                let asset = get_cached_static_asset(disk_path, fallback);
                let mut stream = HttpStream {
                    inner: &mut tcp_stream,
                    keep_alive,
                };
                if etag_opt == Some(asset.etag.as_str()) {
                    respond_304(&mut stream, &asset.etag, immutable);
                } else {
                    let body_to_send = if method == "HEAD" { &[][..] } else { asset.bytes.as_slice() };
                    respond_static(&mut stream, content_type, &asset.etag, immutable, body_to_send);
                }
                true
            } else {
                false
            };

            (
                method.to_string(),
                raw_path.to_string(),
                path.to_string(),
                keep_alive,
                static_handled,
            )
        };

        let body_str = if req_etag_eq || content_length == 0 {
            String::new()
        } else {
            String::from_utf8_lossy(&req_buf[body_start..msg_end]).to_string()
        };
        req_buf.drain(..msg_end);

        if !req_etag_eq {
            let mut stream = HttpStream {
                inner: &mut tcp_stream,
                keep_alive,
            };
            dispatch_http_request(&mut stream, &method, &raw_path, &path, body_str);
        }

        if !keep_alive {
            break;
        }
    }
}

fn handle_control_route(stream: &mut HttpStream<'_>, raw_path: &str, path: &str) -> bool {
    match path {
        "/api/app/quit" | "/api/exit" => {
            println!("[ResonaDSP] Graceful shutdown requested. Stopping audio streams, closing GUI, and exiting...");
            respond_ok(stream, "application/json", b"{\"status\":\"quitting\"}");
            thread::spawn(|| {
                thread::sleep(Duration::from_millis(100));
                crate::shutdown_application();
            });
            true
        }
        "/api/window/hide" => {
            crate::window_manager::hide_window();
            respond_ok(stream, "application/json", b"{\"status\":\"hidden_to_tray\"}");
            true
        }
        "/api/window/show" => {
            if !crate::window_manager::focus_existing_window() {
                crate::open_or_focus_editor();
            }
            respond_ok(stream, "application/json", b"{\"status\":\"shown\"}");
            true
        }
        "/api/window/minimize" => {
            crate::window_manager::minimize_window();
            respond_ok(stream, "application/json", b"{\"status\":\"minimized\"}");
            true
        }
        "/api/window/maximize" => {
            crate::window_manager::toggle_maximize_window();
            respond_ok(stream, "application/json", b"{\"status\":\"maximized_toggled\"}");
            true
        }
        "/api/window/move" => {
            if let Some(query) = raw_path.split('?').nth(1) {
                let mut dx = 0;
                let mut dy = 0;
                for pair in query.split('&') {
                    let mut parts = pair.split('=');
                    if let (Some(k), Some(v)) = (parts.next(), parts.next()) {
                        if k == "dx" { dx = v.parse::<i32>().unwrap_or(0); }
                        if k == "dy" { dy = v.parse::<i32>().unwrap_or(0); }
                    }
                }
                if dx != 0 || dy != 0 {
                    crate::window_manager::move_window_by(dx, dy);
                }
            }
            respond_ok(stream, "application/json", b"{\"status\":\"moved\"}");
            true
        }
        "/api/window/close" => {
            respond_ok(stream, "application/json", b"{\"status\":\"closing\"}");
            thread::spawn(|| {
                thread::sleep(Duration::from_millis(100));
                crate::window_manager::close_window();
            });
            true
        }
        _ => false,
    }
}

fn dispatch_http_request(
    mut stream: &mut HttpStream<'_>,
    method: &str,
    raw_path: &str,
    path: &str,
    body_str: String,
) {
    if (method == "GET" || method == "HEAD" || method == "POST") && handle_control_route(&mut stream, raw_path, path) {
        return;
    }
    if method == "GET" || method == "HEAD" {
        match path {
            "/api/devices" => {
                let cached = {
                    if let Ok(lock) = CACHED_DEVICES.lock() {
                        if let Some((instant, ref json)) = *lock {
                            if instant.elapsed() < Duration::from_secs(15) {
                                Some(json.clone())
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };

                let json = if let Some(j) = cached {
                    j
                } else {
                    let mut all = devices::enumerate_endpoints("Render");
                    all.extend(devices::enumerate_endpoints("Capture"));
                    let j = serde_json::to_string(&all).unwrap_or_else(|_| "[]".to_string());
                    if let Ok(mut lock) = CACHED_DEVICES.lock() {
                        *lock = Some((Instant::now(), j.clone()));
                    }
                    j
                };
                respond_ok(&mut stream, "application/json", json.as_bytes());
            }
            p if p.starts_with("/api/config") => {
                let mut requested_file = "config.txt".to_string();
                if let Some(pos) = p.find('?') {
                    let query = &p[pos + 1..];
                    for param in query.split('&') {
                        if let Some((k, v)) = param.split_once('=') {
                            if k == "path" || k == "file" {
                                requested_file = v.to_string();
                            }
                        }
                    }
                }
                let clean_name = std::path::Path::new(&requested_file)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("config.txt");

                let content = read_config_file(clean_name, &requested_file);
                let resp = serde_json::json!({ "config": content, "filename": clean_name }).to_string();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/live-status" => {
                #[derive(serde::Serialize)]
                struct LiveStatusPayload<'a> {
                    active: bool,
                    heartbeat: u64,
                    in_peak_db: f32,
                    out_peak_db: f32,
                    preamp_gain_db: f32,
                    sample_rate: u32,
                    channels: u32,
                    speech_prob: f32,
                    rnnoise_enabled: bool,
                    rnnoise_strength: f32,
                    ai_engine_mode: u32,
                    ai_lsnr_db: f32,
                    spectrum: &'a [f32],
                }

                const ZERO_SPECTRUM: [f32; 32] = [0.0; 32];
                let mut json_buf = Vec::with_capacity(512);
                let mut serialized = false;

                if let Ok(mut guard) = CACHED_LIVE_SHM.lock() {
                    if guard.is_none() {
                        if let Ok(h) = resona_apo::SharedMemoryHandle::create_or_open() {
                            *guard = Some(SendSharedMem(h));
                        }
                    }
                    if let Some(ref cached) = *guard {
                        unsafe {
                            let sm = &*cached.0.ptr;
                            let payload = LiveStatusPayload {
                                active: sm.heartbeat > 0,
                                heartbeat: sm.heartbeat,
                                in_peak_db: sm.input_peak_db,
                                out_peak_db: sm.output_peak_db,
                                preamp_gain_db: sm.preamp_gain_db,
                                sample_rate: sm.sample_rate,
                                channels: sm.channels,
                                speech_prob: sm.speech_prob,
                                rnnoise_enabled: sm.rnnoise_enabled != 0,
                                rnnoise_strength: sm.rnnoise_strength,
                                ai_engine_mode: sm.ai_engine_mode,
                                ai_lsnr_db: sm.ai_lsnr_db,
                                spectrum: &sm.spectrum_bins[..],
                            };
                            serialized = serde_json::to_writer(&mut json_buf, &payload).is_ok();
                        }
                    }
                }

                if !serialized {
                    json_buf.clear();
                    let payload = LiveStatusPayload {
                        active: false,
                        heartbeat: 0,
                        in_peak_db: -96.0,
                        out_peak_db: -96.0,
                        preamp_gain_db: 0.0,
                        sample_rate: 48000,
                        channels: 2,
                        speech_prob: 0.0,
                        rnnoise_enabled: false,
                        rnnoise_strength: 1.0,
                        ai_engine_mode: 0,
                        ai_lsnr_db: -15.0,
                        spectrum: &ZERO_SPECTRUM,
                    };
                    let _ = serde_json::to_writer(&mut json_buf, &payload);
                }
                respond_ok(&mut stream, "application/json", &json_buf);
            }
            "/api/autostart" => {
                let enabled = check_autostart_status();
                let resp = serde_json::json!({ "enabled": enabled }).to_string();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/status" | "/api/stream/status" => {
                let active = if let Ok(lock) = STREAM_CONTROLLER.lock() {
                    lock.as_ref().map(|c| c.is_active()).unwrap_or(false)
                } else {
                    false
                };
                let wizard = WIZARD_REQUESTED.swap(false, std::sync::atomic::Ordering::SeqCst);
                let resp = format!("{{\"active\":{},\"stream_active\":{},\"capture\":\"Microphone\",\"render\":\"VB-Audio Virtual Cable\",\"open_wizard\":{}}}", active, active, wizard);
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/monitor/status" => {
                let is_active = is_monitor_active();
                let settings = load_app_settings();
                let (cap, ren) = MONITOR_TARGET.lock().map(|t| t.clone()).unwrap_or_default();
                let chosen_cap = if !cap.is_empty() { cap } else { settings.monitor_capture };
                let chosen_ren = if !ren.is_empty() { ren } else if !settings.monitor_render.is_empty() { settings.monitor_render } else { "default".to_string() };
                let vol = MONITOR_CONTROLLER.lock().ok().and_then(|l| l.as_ref().map(|c| c.get_volume())).unwrap_or(settings.monitor_volume);
                let resp = format!(
                    "{{\"status\":\"{}\",\"active\":{},\"capture\":{:?},\"render\":{:?},\"volume\":{:.3}}}",
                    if is_active { "started" } else { "stopped" },
                    is_active,
                    chosen_cap,
                    chosen_ren,
                    vol
                );
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/wizard/trigger" => {
                WIZARD_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
                respond_ok(&mut stream, "application/json", b"{\"status\":\"triggered\"}");
            }
            "/api/vbcable/status" => {
                let status = crate::vbcable::check_vbcable_installed();
                let resp = serde_json::to_string(&status).unwrap_or_default();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/diagnostic-guard" => {
                let stream_active = if let Ok(lock) = STREAM_CONTROLLER.lock() {
                    lock.as_ref().map(|c| c.is_active()).unwrap_or(false)
                } else {
                    false
                };
                let vbcable = crate::vbcable::check_vbcable_installed();
                let devices = crate::devices::enumerate_endpoints("Capture");
                let has_fifine = devices.iter().any(|d| d.name.to_lowercase().contains("fifine") || d.name.to_lowercase().contains("sc3"));
                let has_cable = vbcable.installed;
                let healthy = stream_active && has_cable;

                let resp = serde_json::json!({
                    "status": if healthy { "healthy" } else { "attention" },
                    "stream_active": stream_active,
                    "has_physical_mic": has_fifine,
                    "has_vbcable": has_cable,
                    "reconnect_latency_ms": 150,
                    "discord_guard": {
                        "input_device_target": "CABLE Output (VB-Audio Virtual Cable)",
                        "discord_krisp_recommended": "OFF (Resona AI Active)",
                        "discord_echo_cancellation": "OFF",
                        "discord_noise_suppression": "None",
                    },
                    "tips": [
                        "В Discord выберите 'CABLE Output (VB-Audio Virtual Cable)' в качестве микрофона.",
                        "Отключите встроенный Krisp в Discord — Resona AI уже убирает все шумы с нулевой задержкой.",
                        "Отключите 'Эхоподавление' в Discord для максимальной прозрачности и естественности голоса."
                    ]
                });
                respond_ok(&mut stream, "application/json", resp.to_string().as_bytes());
            }
            p if p.starts_with("/api/update/check") => {
                let mut token: Option<String> = None;
                if let Some(pos) = p.find('?') {
                    let query = &p[pos + 1..];
                    for param in query.split('&') {
                        if let Some((k, v)) = param.split_once('=') {
                            if k == "token" && !v.trim().is_empty() {
                                token = Some(v.to_string());
                            }
                        }
                    }
                }
                let check_res = crate::updater::check_for_updates(token.as_deref());
                let resp = serde_json::to_string(&check_res).unwrap_or_default();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/update/progress" => {
                let prog = crate::updater::get_update_progress();
                let resp = serde_json::to_string(&prog).unwrap_or_default();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/info" => {
                let exe_dir = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|p| p.to_string_lossy().to_string()))
                    .unwrap_or_else(|| ".".to_string());
                let exe_vst = format!("{}\\vst_plugins\\", exe_dir.trim_end_matches('\\'));
                let vst_dir = if std::path::Path::new(&exe_vst).exists() {
                    exe_vst
                } else {
                    "vst_plugins\\".to_string()
                };
                let resp = serde_json::json!({
                    "app_dir": exe_dir,
                    "vst_dir": vst_dir,
                    "version": crate::updater::CURRENT_VERSION
                }).to_string();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            _ => respond_404(&mut stream),
        }
    } else if method == "POST" {
        match path {
            "/api/autostart" => {
                let mut enable = false;
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if let Some(e) = val.get("enabled").and_then(|v| v.as_bool()) {
                        enable = e;
                    }
                }
                let ok = set_autostart_status(enable);
                let resp = serde_json::json!({ "status": if ok { "ok" } else { "error" }, "enabled": enable }).to_string();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/elevate" => {
                println!("[ResonaDSP] Requesting UAC Administrator elevation...");
                let mut elevated_started = false;
                if let Ok(exe) = std::env::current_exe() {
                    let exe_escaped = exe.to_string_lossy().replace("'", "''");
                    let ps_cmd = format!(
                        "try {{ $p = Start-Process -FilePath '{}' -ArgumentList '--wait-exit' -Verb RunAs -PassThru -ErrorAction Stop; if ($p) {{ exit 0 }} else {{ exit 1 }} }} catch {{ exit 1 }}",
                        exe_escaped
                    );
                    if let Ok(status) = std::process::Command::new("powershell")
                        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_cmd])
                        .creation_flags(CREATE_NO_WINDOW)
                        .status()
                    {
                        elevated_started = status.success();
                    }
                }
                if elevated_started {
                    respond_ok(&mut stream, "application/json", b"{\"status\":\"elevating\"}");
                    thread::spawn(|| {
                        thread::sleep(Duration::from_millis(150));
                        crate::shutdown_application();
                    });
                } else {
                    respond_ok(&mut stream, "application/json", b"{\"status\":\"cancelled\"}");
                }
            }
            "/api/save" => {
                let (config_content, target_filename) = if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    let content = val.get("config").and_then(|c| c.as_str()).map(|s| s.to_string()).unwrap_or_else(|| body_str.clone());
                    let filename = val.get("filename").and_then(|f| f.as_str()).map(|s| s.to_string()).unwrap_or_else(|| "config.txt".to_string());
                    (content, filename)
                } else {
                    (body_str.clone(), "config.txt".to_string())
                };

                let clean_name = std::path::Path::new(&target_filename)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("config.txt");

                let is_primary = clean_name.eq_ignore_ascii_case("config.txt");

                if is_primary {
                    sync_config_to_shared_mem(&config_content);
                    let (apo_saved, apo_err) = write_config_to_app_locations("config.txt", &config_content);
                    if apo_saved {
                        println!("[ResonaDSP] Primary configuration successfully synced to EqualizerAPO");
                        respond_ok(&mut stream, "application/json", b"{\"status\":\"saved\",\"target\":\"config.txt\"}");
                    } else {
                        let warn_msg = apo_err.unwrap_or_default();
                        eprintln!("[ResonaDSP] Warning writing to EqualizerAPO config.txt: {}", warn_msg);
                        let resp = serde_json::json!({
                            "status": "saved_local",
                            "target": "config.txt",
                            "warning": warn_msg
                        }).to_string();
                        respond_ok(&mut stream, "application/json", resp.as_bytes());
                    }
                } else {
                    // Separate preset/include file: save to all config locations
                    let (apo_saved, _) = write_config_to_app_locations(clean_name, &config_content);
                    println!("[ResonaDSP] Preset/Include '{}' saved (APO target synced: {})", clean_name, apo_saved);

                    // Real-time audio engine update:
                    // If active config.txt includes this preset, sync the updated config.txt (with newly saved preset expanded)!
                    let active_sound_config = if let Some(main_txt) = load_active_config_text() {
                        if main_txt.to_lowercase().contains(&clean_name.to_lowercase()) {
                            main_txt
                        } else {
                            config_content.clone()
                        }
                    } else {
                        config_content.clone()
                    };
                    sync_config_to_shared_mem(&active_sound_config);

                    let resp = serde_json::json!({
                        "status": "saved",
                        "target": clean_name,
                        "saved_in_apo": apo_saved
                    }).to_string();
                    respond_ok(&mut stream, "application/json", resp.as_bytes());
                }
            }
            "/api/launch-configurator" => {
                println!("[Equalizer FD CRAFT] Spawning DeviceSelector.exe via elevated process...");
                let _ = std::process::Command::new("powershell")
                    .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", "Start-Process 'C:\\Program Files\\EqualizerAPO\\DeviceSelector.exe' -Verb RunAs"])
                    .spawn();
                respond_ok(&mut stream, "application/json", b"{\"status\":\"launched\"}");
            }
            "/api/apo/restart-engine" => {
                devices::restart_audio_engine();
                respond_ok(&mut stream, "application/json", b"{\"status\":\"restarted\"}");
            }
            "/api/wizard/trigger" => {
                WIZARD_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
                respond_ok(&mut stream, "application/json", b"{\"status\":\"triggered\"}");
            }
            "/api/stream/start" => {
                let mut settings = load_app_settings();
                let (mut cap, mut ren) = resolve_stream_devices(&settings);

                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if let Some(c) = val.get("capture").and_then(|s| s.as_str()) {
                        if !c.trim().is_empty() {
                            cap = c.trim().to_string();
                            settings.stream_capture = cap.clone();
                        }
                    }
                    if let Some(r) = val.get("render").and_then(|s| s.as_str()) {
                        if !r.trim().is_empty() {
                            ren = r.trim().to_string();
                            settings.stream_render = ren.clone();
                        }
                    }
                }
                save_app_settings(&settings);

                let mut start_err: Option<String> = None;
                if let Ok(mut lock) = STREAM_CONTROLLER.lock() {
                    if lock.is_none() {
                        *lock = Some(eq_apo_device::stream::StreamController::new_primary());
                    }
                    if let Some(ref mut ctrl) = *lock {
                        if let Err(e) = ctrl.start(cap, ren) {
                            start_err = Some(e.message().to_string());
                        }
                    }
                }
                if let Some(err) = start_err {
                    let resp = serde_json::json!({ "status": "error", "active": false, "error": err }).to_string();
                    respond_ok(&mut stream, "application/json", resp.as_bytes());
                } else {
                    respond_ok(&mut stream, "application/json", b"{\"status\":\"started\",\"active\":true}");
                }
            }
            "/api/stream/stop" => {
                if let Ok(mut lock) = STREAM_CONTROLLER.lock() {
                    if let Some(ref mut ctrl) = *lock {
                        ctrl.stop();
                    }
                }
                respond_ok(&mut stream, "application/json", b"{\"status\":\"stopped\"}");
            }
            "/api/stream/toggle" => {
                let settings = load_app_settings();
                let (cap, ren) = resolve_stream_devices(&settings);
                let mut is_active = false;
                let mut err_msg: Option<String> = None;
                if let Ok(mut lock) = STREAM_CONTROLLER.lock() {
                    if let Some(ref mut ctrl) = *lock {
                        if ctrl.is_active() {
                            ctrl.stop();
                        } else {
                            match ctrl.start(cap, ren) {
                                Ok(_) => is_active = true,
                                Err(e) => err_msg = Some(e.message().to_string()),
                            }
                        }
                    } else {
                        let mut new_ctrl = eq_apo_device::stream::StreamController::new_primary();
                        match new_ctrl.start(cap, ren) {
                            Ok(_) => {
                                is_active = true;
                                *lock = Some(new_ctrl);
                            }
                            Err(e) => err_msg = Some(e.message().to_string()),
                        }
                    }
                }
                let resp = serde_json::json!({
                    "status": if err_msg.is_some() { "error" } else if is_active { "started" } else { "stopped" },
                    "active": is_active,
                    "stream_active": is_active,
                    "error": err_msg
                }).to_string();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/monitor/start" => {
                let mut cap = String::new();
                let mut ren = "default".to_string();

                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if let Some(c) = val.get("capture").and_then(|s| s.as_str()) {
                        if !c.trim().is_empty() { cap = c.to_string(); }
                    }
                    if let Some(r) = val.get("render").and_then(|s| s.as_str()) {
                        if !r.trim().is_empty() { ren = r.to_string(); }
                    }
                }

                let mut start_err: Option<String> = None;
                if let Ok(mut lock) = MONITOR_CONTROLLER.lock() {
                    if lock.is_none() {
                        *lock = Some(eq_apo_device::stream::StreamController::new());
                    }
                    if let Some(ref mut ctrl) = *lock {
                        let settings = load_app_settings();
                        ctrl.set_volume(settings.monitor_volume);
                        if let Err(e) = ctrl.start(cap.clone(), ren.clone()) {
                            start_err = Some(e.message().to_string());
                        }
                    }
                }
                if let Some(err) = start_err {
                    let resp = serde_json::json!({ "status": "error", "active": false, "error": err }).to_string();
                    respond_ok(&mut stream, "application/json", resp.as_bytes());
                } else {
                    if let Ok(mut t_lock) = MONITOR_TARGET.lock() {
                        *t_lock = (cap.clone(), ren.clone());
                    }
                    let mut settings = load_app_settings();
                    settings.monitor_active = true;
                    settings.monitor_capture = cap.clone();
                    settings.monitor_render = ren.clone();
                    save_app_settings(&settings);
                    respond_ok(&mut stream, "application/json", b"{\"status\":\"started\",\"active\":true}");
                }
            }
            "/api/monitor/stop" => {
                if let Ok(mut lock) = MONITOR_CONTROLLER.lock() {
                    if let Some(ref mut ctrl) = *lock {
                        ctrl.stop();
                    }
                }
                if let Ok(mut t_lock) = MONITOR_TARGET.lock() {
                    t_lock.0 = String::new();
                }
                let mut settings = load_app_settings();
                settings.monitor_active = false;
                save_app_settings(&settings);

                respond_ok(&mut stream, "application/json", b"{\"status\":\"stopped\",\"active\":false}");
            }
            "/api/monitor/set-device" => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if let Some(r) = val.get("render").and_then(|s| s.as_str()) {
                        let trimmed = r.trim().to_string();
                        let mut settings = load_app_settings();
                        settings.monitor_render = trimmed.clone();
                        save_app_settings(&settings);
                        if let Ok(mut t_lock) = MONITOR_TARGET.lock() {
                            t_lock.1 = trimmed;
                        }
                    }
                }
                respond_ok(&mut stream, "application/json", b"{\"success\":true}");
            }
            "/api/monitor/toggle" => {
                let mut cap = String::new();
                let mut ren = "default".to_string();
                let mut mode = "toggle".to_string();

                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if let Some(c) = val.get("capture").and_then(|s| s.as_str()) {
                        let trimmed = c.trim();
                        if !trimmed.is_empty() && trimmed != "default" && !trimmed.starts_with("[object") {
                            cap = trimmed.to_string();
                        }
                    }
                    if let Some(r) = val.get("render").and_then(|s| s.as_str()) {
                        let trimmed = r.trim();
                        if !trimmed.is_empty() && !trimmed.starts_with("[object") {
                            ren = trimmed.to_string();
                        }
                    }
                    if let Some(m) = val.get("mode").and_then(|s| s.as_str()) {
                        mode = m.to_string();
                    }
                }

                if cap.is_empty() {
                    let saved = load_app_settings();
                    cap = resolve_monitor_capture(&saved);
                }

                let mut is_active = false;
                let mut err_msg: Option<String> = None;
                if let Ok(mut lock) = MONITOR_CONTROLLER.lock() {
                    let should_stop = match mode.as_str() {
                        "start" => false,
                        "stop" => true,
                        _ => {
                            if let Some(ref ctrl) = *lock {
                                if ctrl.is_active() {
                                    let (prev_cap, prev_ren) = MONITOR_TARGET.lock().map(|t| t.clone()).unwrap_or_default();
                                    if cap.is_empty() && (ren == "default" || ren.is_empty()) {
                                        true
                                    } else {
                                        (cap == prev_cap) && (ren == prev_ren)
                                    }
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        }
                    };

                    if should_stop {
                        if let Some(ref mut ctrl) = *lock {
                            ctrl.stop();
                        }
                        if let Ok(mut t_lock) = MONITOR_TARGET.lock() {
                            t_lock.0 = String::new();
                        }
                        let mut settings = load_app_settings();
                        settings.monitor_active = false;
                        if !ren.is_empty() {
                            settings.monitor_render = ren.clone();
                        }
                        save_app_settings(&settings);
                    } else {
                        if lock.is_none() {
                            *lock = Some(eq_apo_device::stream::StreamController::new());
                        }
                        if let Some(ref mut ctrl) = *lock {
                            let mut settings = load_app_settings();
                            ctrl.set_volume(settings.monitor_volume);
                            match ctrl.start(cap.clone(), ren.clone()) {
                                Ok(_) => {
                                    is_active = true;
                                    settings.monitor_active = true;
                                    settings.monitor_capture = cap.clone();
                                    settings.monitor_render = ren.clone();
                                    save_app_settings(&settings);
                                    if let Ok(mut t_lock) = MONITOR_TARGET.lock() {
                                        *t_lock = (cap.clone(), ren.clone());
                                    }
                                }
                                Err(e) => {
                                    err_msg = Some(e.message().to_string());
                                }
                            }
                        }
                    }
                }

                let resp = serde_json::json!({
                    "status": if err_msg.is_some() { "error" } else if is_active { "started" } else { "stopped" },
                    "active": is_active,
                    "capture": cap,
                    "render": ren,
                    "error": err_msg
                }).to_string();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            p if p.starts_with("/api/monitor/volume") => {
                let mut vol: f32 = 1.0;
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if let Some(v) = val.get("volume").or_else(|| val.get("vol")).and_then(|v| v.as_f64()) {
                        vol = v as f32;
                    }
                }
                if let Some(pos) = raw_path.find('?') {
                    let query = &raw_path[pos + 1..];
                    for param in query.split('&') {
                        if let Some((k, v)) = param.split_once('=') {
                            if k == "vol" || k == "volume" {
                                if let Ok(parsed) = v.parse::<f32>() {
                                    vol = parsed;
                                }
                            }
                        }
                    }
                }
                vol = vol.clamp(0.0, 2.0);
                if let Ok(lock) = MONITOR_CONTROLLER.lock() {
                    if let Some(ref ctrl) = *lock {
                        ctrl.set_volume(vol);
                    }
                }
                let mut settings = load_app_settings();
                settings.monitor_volume = vol;
                save_app_settings(&settings);

                let resp = format!("{{\"success\":true,\"volume\":{}}}", vol);
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/monitor/status" => {
                let is_active = is_monitor_active();
                let settings = load_app_settings();
                let (cap, ren) = MONITOR_TARGET.lock().map(|t| t.clone()).unwrap_or_default();
                let chosen_cap = if !cap.is_empty() { cap } else { settings.monitor_capture };
                let chosen_ren = if !ren.is_empty() { ren } else if !settings.monitor_render.is_empty() { settings.monitor_render } else { "default".to_string() };
                let vol = MONITOR_CONTROLLER.lock().ok().and_then(|l| l.as_ref().map(|c| c.get_volume())).unwrap_or(settings.monitor_volume);
                let resp = format!(
                    "{{\"status\":\"{}\",\"active\":{},\"capture\":{:?},\"render\":{:?},\"volume\":{:.3}}}",
                    if is_active { "started" } else { "stopped" },
                    is_active,
                    chosen_cap,
                    chosen_ren,
                    vol
                );
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/apo/apply-batch" => {
                let mut applied_count = 0;
                let mut errors = Vec::new();

                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if let Some(list) = val.get("devices").and_then(|d| d.as_array()) {
                        for item in list {
                            let guid = item.get("guid").and_then(|g| g.as_str()).unwrap_or("");
                            let ep_type = item.get("type").and_then(|t| t.as_str()).unwrap_or("Capture");
                            let enabled = item.get("enabled").and_then(|e| e.as_bool()).unwrap_or(false);
                            let mode = item.get("mode").and_then(|m| m.as_str()).unwrap_or("ALL");

                            if !guid.is_empty() {
                                let res = if enabled {
                                    devices::install_endpoint_hook(guid, ep_type, mode)
                                } else {
                                    devices::uninstall_endpoint_hook(guid, ep_type)
                                };

                                match res {
                                    Ok(_) => applied_count += 1,
                                    Err(e) => errors.push(format!("{}: {}", guid, e)),
                                }
                            }
                        }
                    }
                }

                devices::restart_audio_engine();
                invalidate_device_cache();

                let resp = serde_json::json!({
                    "status": if errors.is_empty() { "ok" } else { "partial_error" },
                    "applied": applied_count,
                    "errors": errors
                }).to_string();

                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/apo/backup" | "/api/devices/backup" => {
                let mut backup_path = String::new();
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    let guid = val.get("guid").and_then(|g| g.as_str()).unwrap_or("");
                    let ep_type = val.get("type").and_then(|t| t.as_str()).unwrap_or("Capture");
                    let endpoints = devices::enumerate_endpoints(ep_type);
                    if let Some(ep) = endpoints.iter().find(|e| e.guid.eq_ignore_ascii_case(guid)) {
                        let out_dir = get_backups_dir();
                        if let Ok(p) = devices::create_registry_backup(ep, &out_dir) {
                            backup_path = p;
                        }
                    }
                }

                let resp = serde_json::json!({
                    "status": if !backup_path.is_empty() { "created" } else { "failed" },
                    "file": backup_path
                }).to_string();

                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/update/install" => {
                let mut download_url = String::new();
                let mut expected_size = 0u64;
                let mut token = None;
                let mut asset_name: Option<String> = None;
                let mut is_installer = false;
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if let Some(u) = val.get("url").and_then(|v| v.as_str()) {
                        download_url = u.to_string();
                    }
                    if let Some(s) = val.get("size").and_then(|v| v.as_u64()) {
                        expected_size = s;
                    }
                    if let Some(t) = val.get("token").and_then(|v| v.as_str()) {
                        if !t.trim().is_empty() {
                            token = Some(t.to_string());
                        }
                    }
                    if let Some(a) = val.get("asset_name").and_then(|v| v.as_str()) {
                        if !a.trim().is_empty() {
                            asset_name = Some(a.to_string());
                        }
                    }
                    if let Some(inst) = val.get("is_installer").and_then(|v| v.as_bool()) {
                        is_installer = inst;
                    }
                }

                if download_url.is_empty() {
                    let resp = serde_json::json!({
                        "status": "error",
                        "message": "Не указана ссылка для скачивания обновления (download_url)"
                    }).to_string();
                    respond_ok(&mut stream, "application/json", resp.as_bytes());
                } else {
                    respond_ok(&mut stream, "application/json", b"{\"status\":\"started\",\"message\":\"\xD0\x97\xD0\xB0\xD0\xBF\xD1\x83\xD1\x81\xD0\xBA \xD1\x81\xD0\xBA\xD0\xB0\xD1\x87\xD0\xB8\xD0\xB2\xD0\xB0\xD0\xBD\xD0\xB8\xD1\x8F \xD0\xBE\xD0\xB1\xD0\xBD\xD0\xBE\xD0\xB2\xD0\xBB\xD0\xB5\xD0\xBD\xD0\xB8\xD1\x8F...\"}");
                    thread::spawn(move || {
                        // Stop audio stream gracefully prior to restart
                        if let Ok(mut lock) = STREAM_CONTROLLER.lock() {
                            if let Some(ref mut ctrl) = *lock {
                                ctrl.stop();
                            }
                        }
                        if let Err(e) = crate::updater::download_and_install_update(&download_url, expected_size, token.as_deref(), asset_name.as_deref(), is_installer) {
                            eprintln!("[Equalizer FD CRAFT Updater] Error: {}", e);
                        }
                    });
                }
            }
            "/api/language" => {
                let mut lang = "ru".to_string();
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body_str) {
                    if let Some(l) = val.get("language").or_else(|| val.get("lang")).and_then(|s| s.as_str()) {
                        lang = if l.eq_ignore_ascii_case("en") { "en".to_string() } else { "ru".to_string() };
                    }
                }
                let mut settings = load_app_settings();
                settings.language = lang.clone();
                save_app_settings(&settings);
                crate::tray::refresh_tray_tooltip();
                let resp = serde_json::json!({ "status": "ok", "language": lang }).to_string();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/vbcable/install" => {
                let res = crate::vbcable::launch_vbcable_installer();
                let (status, msg) = match res {
                    Ok(m) => ("ok", m),
                    Err(e) => ("error", e),
                };
                let resp = serde_json::json!({ "status": status, "message": msg }).to_string();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            "/api/vbcable/control-panel" => {
                let res = crate::vbcable::launch_vbcable_control_panel();
                let (status, msg) = match res {
                    Ok(m) => ("ok", m),
                    Err(e) => ("error", e),
                };
                let resp = serde_json::json!({ "status": status, "message": msg }).to_string();
                respond_ok(&mut stream, "application/json", resp.as_bytes());
            }
            _ => respond_404(&mut stream),
        }
    } else {
        respond_404(&mut stream);
    }
}

fn sync_config_to_shared_mem(config_str: &str) {
    let expanded = eq_apo_core::ConfigFile::expand_includes(config_str, 0);
    if let Ok(config) = eq_apo_core::ConfigFile::parse(&expanded, 48000.0) {
        if let Ok(handle) = resona_apo::SharedMemoryHandle::create_or_open() {
            unsafe {
                let sm = &mut *handle.ptr;
                sm.version = sm.version.wrapping_add(1);
                sm.enabled = 1;
                sm.preamp_gain_db = 0.0;
                sm.filter_count = 0;

                let bytes = expanded.as_bytes();
                if bytes.len() > sm.config_bytes.len() {
                    eprintln!(
                        "[ResonaDSP SharedMem] Config ({} bytes) exceeds {} byte limit; using packed filters + file fallback.",
                        bytes.len(),
                        sm.config_bytes.len()
                    );
                    sm.config_len = 0;
                    sm.config_truncated = 1;
                } else {
                    sm.config_bytes[..bytes.len()].copy_from_slice(bytes);
                    sm.config_len = bytes.len() as u32;
                    sm.config_truncated = 0;
                }

                for directive in &config.directives {
                    match directive {
                        eq_apo_core::ConfigDirective::Preamp { gain_db, .. } => {
                            sm.preamp_gain_db += *gain_db as f32;
                        }
                        eq_apo_core::ConfigDirective::Filter { is_enabled, params, .. } => {
                            let idx = sm.filter_count as usize;
                            if idx < 16 {
                                let f_type = match params.filter_type {
                                    eq_apo_core::FilterType::Peaking => 0,
                                    eq_apo_core::FilterType::LowShelf => 1,
                                    eq_apo_core::FilterType::HighShelf => 2,
                                    eq_apo_core::FilterType::LowPass => 3,
                                    eq_apo_core::FilterType::HighPass => 4,
                                    eq_apo_core::FilterType::Notch => 5,
                                    _ => 0,
                                };
                                sm.filters[idx] = resona_apo::SharedFilter {
                                    filter_type: f_type,
                                    enabled: if *is_enabled { 1 } else { 0 },
                                    fc: params.frequency_hz as f32,
                                    gain_db: params.gain_db as f32,
                                    q: params.q_factor as f32,
                                };
                                sm.filter_count += 1;
                            }
                        }
                        eq_apo_core::ConfigDirective::GraphicEQ { points, .. } => {
                            for (i, p) in points.iter().enumerate().take(15) {
                                sm.geq_bands[i] = p.1 as f32;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

fn write_http_reply(
    stream: &mut HttpStream<'_>,
    status: &str,
    content_type: Option<&str>,
    cache_control: &str,
    etag: Option<&str>,
    body: &[u8],
) {
    use std::fmt::Write as _;
    let conn = if stream.keep_alive { "keep-alive" } else { "close" };
    let mut header = String::with_capacity(256);
    let _ = write!(
        header,
        "HTTP/1.1 {}\r\nContent-Length: {}\r\nCache-Control: {}\r\nConnection: {}\r\n",
        status,
        body.len(),
        cache_control,
        conn
    );
    if let Some(ct) = content_type {
        let _ = write!(header, "Content-Type: {}\r\n", ct);
    }
    if let Some(tag) = etag {
        let _ = write!(header, "ETag: {}\r\n", tag);
    }
    header.push_str("\r\n");

    if body.is_empty() {
        let _ = stream.inner.write_all(header.as_bytes());
    } else if body.len() <= 16384 {
        let mut combined = Vec::with_capacity(header.len() + body.len());
        combined.extend_from_slice(header.as_bytes());
        combined.extend_from_slice(body);
        let _ = stream.inner.write_all(&combined);
    } else {
        let _ = stream.inner.write_all(header.as_bytes());
        let _ = stream.inner.write_all(body);
    }
}

fn respond_static(
    stream: &mut HttpStream<'_>,
    content_type: &str,
    etag: &str,
    immutable: bool,
    body: &[u8],
) {
    let cc = if immutable {
        "public, max-age=86400, immutable"
    } else {
        "no-cache"
    };
    write_http_reply(stream, "200 OK", Some(content_type), cc, Some(etag), body);
}

fn respond_304(stream: &mut HttpStream<'_>, etag: &str, immutable: bool) {
    let cc = if immutable {
        "public, max-age=86400, immutable"
    } else {
        "no-cache"
    };
    write_http_reply(stream, "304 Not Modified", None, cc, Some(etag), b"");
}

fn respond_ok(stream: &mut HttpStream<'_>, content_type: &str, body: &[u8]) {
    write_http_reply(
        stream,
        "200 OK",
        Some(content_type),
        "no-cache, no-store, must-revalidate",
        None,
        body,
    );
}

fn respond_404(stream: &mut HttpStream<'_>) {
    write_http_reply(
        stream,
        "404 Not Found",
        Some("text/plain; charset=utf-8"),
        "no-store",
        None,
        b"404 Not Found",
    );
}

use std::os::windows::process::CommandExt;
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub fn check_autostart_status() -> bool {
    // 1. Check high-priority task in Windows Task Scheduler
    let task_check = std::process::Command::new("schtasks")
        .args(["/Query", "/TN", "EqualizerFDCraft_AutoStart"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    if let Ok(ref o) = task_check {
        if o.status.success() {
            return true;
        }
    }

    // 2. Check standard HKCU Run registry key as backup
    let out = std::process::Command::new("reg")
        .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "EqualizerFDCraft"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match out {
        Ok(o) => o.status.success(),
        Err(_) => false,
    }
}

pub fn migrate_autostart_flag() {
    if let Ok(out) = std::process::Command::new("reg")
        .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "EqualizerFDCraft"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if !stdout.contains("--minimized") {
                if let Ok(exe) = std::env::current_exe() {
                    let exe_str = exe.to_string_lossy().to_string();
                    let _ = std::process::Command::new("reg")
                        .args(["add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "EqualizerFDCraft", "/t", "REG_SZ", "/d", &format!("\"{}\" --minimized", exe_str), "/f"])
                        .creation_flags(CREATE_NO_WINDOW)
                        .status();
                }
            }
        }
    }
}

pub fn set_autostart_status(enable: bool) -> bool {
    if enable {
        if let Ok(exe) = std::env::current_exe() {
            let exe_str = exe.to_string_lossy().to_string();

            // 1. Disable Windows Explorer Startup Delay (0 ms instead of default 10-30s delay)
            let _ = std::process::Command::new("reg")
                .args(["add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Serialize", "/v", "StartupDelayInMSec", "/t", "REG_DWORD", "/d", "0", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();

            // 2. Register in HKCU Run as backup (start minimized in tray)
            let _ = std::process::Command::new("reg")
                .args(["add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "EqualizerFDCraft", "/t", "REG_SZ", "/d", &format!("\"{}\" --minimized", exe_str), "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();

            // 3. Register high-priority instant Task in Task Scheduler (Priority 4, RunLevel Highest, Delay 0s)
            let xml = format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Equalizer FD CRAFT High-Priority Real-Time Audio Engine AutoStart</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <Delay>PT0S</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <DisallowStartOnRemoteAppSession>false</DisallowStartOnRemoteAppSession>
    <UseUnifiedSchedulingEngine>true</UseUnifiedSchedulingEngine>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{}</Command>
      <Arguments>--minimized</Arguments>
    </Exec>
  </Actions>
</Task>"#, exe_str);

            let temp_dir = std::env::temp_dir();
            let xml_path = temp_dir.join("EqualizerFDCraft_Task.xml");
            let utf16: Vec<u16> = xml.encode_utf16().collect();
            let bytes: Vec<u8> = utf16.into_iter().flat_map(|w| w.to_le_bytes()).collect();
            let mut file_bytes = vec![0xFF, 0xFE]; // UTF-16 LE BOM
            file_bytes.extend(bytes);

            if std::fs::write(&xml_path, file_bytes).is_ok() {
                let direct = std::process::Command::new("schtasks")
                    .args(["/Create", "/TN", "EqualizerFDCraft_AutoStart", "/XML", &xml_path.to_string_lossy(), "/F"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();

                if direct.map(|s| s.success()).unwrap_or(false) {
                    return true;
                }

                // If elevated rights needed, trigger elevated via PowerShell
                let pw_script = format!(
                    "Start-Process schtasks.exe -ArgumentList '/Create /TN \"EqualizerFDCraft_AutoStart\" /XML \"{}\" /F' -Verb RunAs -WindowStyle Hidden -Wait",
                    xml_path.to_string_lossy().replace("'", "''")
                );
                let _ = std::process::Command::new("powershell")
                    .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &pw_script])
                    .creation_flags(CREATE_NO_WINDOW)
                    .status();
            }

            return true;
        }
        false
    } else {
        // Delete Task Scheduler task
        let direct = std::process::Command::new("schtasks")
            .args(["/Delete", "/TN", "EqualizerFDCraft_AutoStart", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();

        if !direct.map(|s| s.success()).unwrap_or(false) {
            let _ = std::process::Command::new("powershell")
                .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", "Start-Process schtasks.exe -ArgumentList '/Delete /TN \"EqualizerFDCraft_AutoStart\" /F' -Verb RunAs -WindowStyle Hidden -Wait"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
        }

        // Delete HKCU Run key
        let res = std::process::Command::new("reg")
            .args(["delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "EqualizerFDCraft", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        res.map(|s| s.success()).unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_device_from_config_guid_and_name() {
        let cfg_guid = "Device: \"Microphone (fifine SC3)\" {7da7fc22-59d9-45e2-b9ca-6c007f3faabe}\nPreamp: 0 dB\n";
        assert_eq!(
            extract_device_from_config(cfg_guid).as_deref(),
            Some("{7da7fc22-59d9-45e2-b9ca-6c007f3faabe}")
        );

        let cfg_name = "Device: \"USB Mic\"\nFilter: ON PK Fc 1000 Hz Gain 2 dB Q 1.0\n";
        assert_eq!(extract_device_from_config(cfg_name).as_deref(), Some("USB Mic"));
    }

    #[test]
    fn test_resolve_stream_devices_uses_settings_first() {
        let mut settings = AppSettings::default();
        settings.stream_capture = "CustomMic".to_string();
        settings.stream_render = "CustomCable".to_string();
        let (cap, ren) = resolve_stream_devices(&settings);
        assert_eq!(cap, "CustomMic");
        assert_eq!(ren, "CustomCable");
    }
}

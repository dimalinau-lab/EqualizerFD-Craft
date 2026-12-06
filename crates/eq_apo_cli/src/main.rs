#![windows_subsystem = "windows"]

pub mod devices;
pub mod server;
pub mod tray;
pub mod updater;
pub mod vbcable;
pub mod window_manager;

use eq_apo_core::{AudioPipeline, ConfigFile};
use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

const APP_PORT: u16 = 49200; // Dedicated audio application port

fn main() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, HIGH_PRIORITY_CLASS};
        let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
    }

    let args: Vec<String> = env::args().collect();

    let start_minimized = args.iter().skip(1).any(|a| {
        matches!(a.as_str(), "--minimized" | "--tray" | "--hidden" | "minimized" | "tray")
    });
    let wait_exit = args.iter().skip(1).any(|a| a == "--wait-exit");

    if args.len() < 2 || start_minimized || wait_exit || args[1] == "gui" || args[1] == "editor" {
        // Default desktop application mode (double-click, 'editor', or autostart '--minimized')
        updater::cleanup_previous_update();
        launch_desktop_program(start_minimized, wait_exit);
        return;
    }

    let command = &args[1];
    match command.as_str() {
        "server" => {
            let port = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(APP_PORT);
            let _ = server::start_embedded_server(port);
            println!("Server running on http://127.0.0.1:{}", port);
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        "stream" => {
            let cap_kw = args.get(2).map(|s| s.as_str()).unwrap_or("fifine");
            let ren_kw = args.get(3).map(|s| s.as_str()).unwrap_or("VB-Audio");
            println!("===========================================================");
            println!("  ResonaDSP Real-Time Audio Bridge (WASAPI)");
            println!("  Capture Device Keyword: '{}'", cap_kw);
            println!("  Render Device Keyword:  '{}'", ren_kw);
            println!("===========================================================");
            let mut ctrl = eq_apo_device::stream::StreamController::new();
            if let Err(e) = ctrl.start(cap_kw.to_string(), ren_kw.to_string()) {
                eprintln!("Failed to start stream: {:?}", e);
                return;
            }
            println!("Bridge is RUNNING. Press [ENTER] to stop.");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            ctrl.stop();
            return;
        }
        "install-hooks" => {
            install_driver_hooks();
            return;
        }
        "test-tray" => {
            println!("Testing native system tray registration...");
            tray::run_tray_test();
            return;
        }
        "devices" => {
            let filter_type = args.get(2).map(|s| s.as_str()).unwrap_or("All");
            let mut all_endpoints = Vec::new();

            if filter_type.eq_ignore_ascii_case("Render") || filter_type.eq_ignore_ascii_case("All") {
                all_endpoints.extend(devices::enumerate_endpoints("Render"));
            }
            if filter_type.eq_ignore_ascii_case("Capture") || filter_type.eq_ignore_ascii_case("All") {
                all_endpoints.extend(devices::enumerate_endpoints("Capture"));
            }

            println!("Found {} Windows Audio Endpoints:", all_endpoints.len());
            println!("{:<10} {:<38} {:<35} {:<12}", "TYPE", "GUID", "DEVICE NAME", "APO STATUS");
            println!("{:-<10} {:-<38} {:-<35} {:-<12}", "", "", "", "");

            for ep in &all_endpoints {
                let status = if ep.apo_installed {
                    "ACTIVE (APO)"
                } else if ep.has_fx_properties {
                    "Driver Native"
                } else {
                    "No FX"
                };
                let display_name: String = ep.name.chars().take(34).collect();
                println!("{:<10} {:<38} {:<35} {:<12}", ep.endpoint_type, ep.guid, display_name, status);
            }
        }
        "backup" => {
            if args.len() < 4 {
                eprintln!("Usage: ResonaDSP backup <guid> <Render|Capture>");
                return;
            }
            let guid = &args[2];
            let ep_type = &args[3];
            let endpoints = devices::enumerate_endpoints(ep_type);
            if let Some(ep) = endpoints.iter().find(|e| e.guid.eq_ignore_ascii_case(guid)) {
                let backup_dir = server::get_backups_dir();
                match devices::create_registry_backup(ep, &backup_dir) {
                    Ok(path) => println!("Backup successfully written to '{}'", path),
                    Err(e) => eprintln!("Backup failed: {}", e),
                }
            } else {
                eprintln!("Device GUID '{}' not found in {}", guid, ep_type);
            }
        }
        "parse" => {
            if args.len() < 3 {
                eprintln!("Error: missing config path");
                return;
            }
            let path = &args[2];
            let content = fs::read_to_string(path).expect("Failed to read config file");
            let config = ConfigFile::parse(&content, 48000.0).expect("Failed to parse config");
            println!("Successfully parsed {} directives from '{}':", config.directives.len(), path);
            for (i, d) in config.directives.iter().enumerate() {
                println!("  [{:02}] {:?}", i + 1, d);
            }
        }
        "response" => {
            if args.len() < 3 {
                eprintln!("Error: missing config path");
                return;
            }
            let path = &args[2];
            let content = fs::read_to_string(path).expect("Failed to read config file");
            let config = ConfigFile::parse(&content, 48000.0).expect("Failed to parse config");
            let pipeline = AudioPipeline::from_config(&config, 48000.0);
            let curve = pipeline.generate_response_curve(200, 10.0, 20000.0);
            let json = serde_json::to_string_pretty(&curve).expect("Failed to serialize response curve");

            if args.len() >= 4 {
                let out_path = &args[3];
                fs::write(out_path, &json).expect("Failed to write output JSON");
                println!("Frequency response (200 points) written to '{}'", out_path);
            } else {
                println!("{}", json);
            }
        }
        "bench" => {
            if args.get(2).map(|s| s.as_str()) == Some("--full") {
                let duration_sec: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2);
                let path = args.get(4).map(|s| s.as_str()).unwrap_or("config.txt");
                let content = fs::read_to_string(path).unwrap_or_else(|_| {
                    "Preamp: 0.0 dB\nRNNoise: ON 0.85\nFilter: ON PK Fc 1000 Hz Gain 4.0 dB Q 1.41\n".to_string()
                });
                let mut engine = resona_apo::dsp::ResonaDspEngine::new(48000.0, 2);
                engine.sync_from_config_text(&content);
                if engine.rnnoise.enabled {
                    let _ = engine.rnnoise.preload_sync();
                }

                let hop = 480usize;
                let mut template = vec![0.0f32; hop * 2];
                for f in 0..hop {
                    let t = (f as f32) / 48000.0;
                    let s = (2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.08
                        + (2.0 * std::f32::consts::PI * 1000.0 * t).sin() * 0.04;
                    template[f * 2] = s;
                    template[f * 2 + 1] = s;
                }
                let mut buffer = template.clone();

                println!("Running full ResonaDspEngine benchmark for {}s (48kHz stereo, 10ms hops)...", duration_sec);
                let start = Instant::now();
                let mut total_hops = 0u64;

                while start.elapsed().as_secs() < duration_sec {
                    buffer.copy_from_slice(&template);
                    let _ = engine.process_interleaved(&mut buffer, 2);
                    total_hops += 1;
                }

                let elapsed = start.elapsed().as_secs_f64();
                let ms_per_hop = (elapsed * 1000.0) / (total_hops.max(1) as f64);
                let rtf = ms_per_hop / 10.0;

                println!("===========================================================");
                println!("Full DSP Benchmark Results:");
                println!("  Elapsed time:        {:.3} s", elapsed);
                println!("  Processed 10ms hops: {}", total_hops);
                println!("  Avg time per hop:    {:.3} ms / 10.0 ms", ms_per_hop);
                println!("  Real-Time Factor:    {:.3} ({:.1}x real-time)", rtf, 1.0 / rtf.max(1e-6));
                println!("  DSP CPU Budget:      {:.2}% of 10ms frame", rtf * 100.0);
                println!("===========================================================");
            } else {
                let path = args.get(2).map(|s| s.as_str()).unwrap_or(r"C:\Program Files\EqualizerAPO\config\config.txt");
                let duration_sec: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2);
                let content = fs::read_to_string(path).unwrap_or_else(|_| "Preamp: 0.0 dB\nFilter: ON PK Fc 1000 Hz Gain 4.0 dB Q 1.41\n".to_string());
                let config = ConfigFile::parse(&content, 48000.0).expect("Failed to parse config");
                let mut pipeline = AudioPipeline::from_config(&config, 48000.0);

                let buffer_size = 512;
                let mut buffer = vec![0.5f64; buffer_size * 2]; // interleaved stereo

                println!("Running DSP throughput benchmark for {}s...", duration_sec);
                let start = Instant::now();
                let mut total_samples = 0u64;

                while start.elapsed().as_secs() < duration_sec {
                    pipeline.process_interleaved_stereo(&mut buffer);
                    total_samples += (buffer_size * 2) as u64;
                }

                let elapsed = start.elapsed().as_secs_f64();
                let samples_per_sec = (total_samples as f64) / elapsed;
                let real_time_factor = samples_per_sec / (48000.0 * 2.0);

                println!("===========================================================");
                println!("Benchmark Results:");
                println!("  Elapsed time:        {:.3} s", elapsed);
                println!("  Total stereo samples: {}", total_samples);
                println!("  Throughput:          {:.2} Million samples/sec", samples_per_sec / 1_000_000.0);
                println!("  Real-time speedup:   {:.1}x real-time (48kHz stereo)", real_time_factor);
                println!("  DSP Latency margin:  CPU usage at real-time is {:.3}%", 100.0 / real_time_factor);
                println!("===========================================================");
            }
        }
        "help" | "--help" | "-h" => {
            print_help();
        }
        other => {
            eprintln!("Unknown command: '{}'. Run with --help for usage.", other);
        }
    }
}

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, SetLastError, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WIN32_ERROR};
use windows::Win32::System::Threading::CreateMutexW;

static mut INSTANCE_MUTEX: HANDLE = HANDLE(std::ptr::null_mut());

pub fn is_another_instance_running() -> bool {
    unsafe {
        SetLastError(WIN32_ERROR(0));
        match CreateMutexW(None, false, w!("Local\\EqualizerFDCraftInstance")) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    true
                } else {
                    INSTANCE_MUTEX = handle;
                    false
                }
            }
            Err(_) => false,
        }
    }
}

pub fn open_or_focus_editor() {
    if window_manager::focus_existing_window() {
        return;
    }
    let app_url = format!("http://127.0.0.1:{}", APP_PORT);
    launch_browser_window(&app_url);
}

pub fn shutdown_application() -> ! {
    server::stop_all_audio_streams();
    tray::remove_tray_icon();
    window_manager::kill_app_browser_processes();
    std::process::exit(0);
}

pub fn launch_desktop_program(start_minimized: bool, wait_exit: bool) {
    let mut another_running = is_another_instance_running();
    if another_running && wait_exit {
        // Elevation / restart handoff: wait up to 5s for the previous instance to release the mutex
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            another_running = is_another_instance_running();
            if !another_running {
                break;
            }
        }
    }

    if another_running {
        // Wait briefly in case the primary instance is still starting its embedded HTTP server
        for _ in 0..50 {
            if server::is_server_alive(APP_PORT) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if start_minimized {
            return;
        }
        if window_manager::focus_existing_window() {
            return;
        }
        if server::is_server_alive(APP_PORT) {
            open_or_focus_editor();
        }
        return;
    }

    // 1. Ensure ACL permissions for VST plugins once per version & migrate autostart flag in background
    std::thread::spawn(|| {
        server::migrate_autostart_flag();
        let local_app = std::env::var("LOCALAPPDATA")
            .unwrap_or_else(|_| r"C:\Users\Default\AppData\Local".to_string());
        let marker_dir = format!(r"{}\EqualizerFDCraft", local_app);
        let marker_file = format!(r"{}\.vst_acl_version", marker_dir);
        let cur_ver = env!("CARGO_PKG_VERSION");
        let already_done = std::fs::read_to_string(&marker_file)
            .map(|s| s.trim() == cur_ver)
            .unwrap_or(false);
        if !already_done {
            devices::ensure_vst_permissions();
            let _ = std::fs::create_dir_all(&marker_dir);
            let _ = std::fs::write(&marker_file, cur_ver);
        }
    });

    // 2. Start native Win32 system tray notification area icon & menu
    tray::start_tray_service();

    // 3. Start background embedded server on port 49200 (accept loop starts before return)
    if let Err(e) = server::start_embedded_server(APP_PORT) {
        eprintln!("[Equalizer FD CRAFT] Failed to start embedded HTTP server: {}", e);
        if !start_minimized && server::is_server_alive(APP_PORT) {
            open_or_focus_editor();
        }
        tray::remove_tray_icon();
        return;
    }

    // 4. Launch standalone desktop application window unless started minimized (autostart)
    if !start_minimized {
        open_or_focus_editor();
    }

    // 5. Monitor application window and cleanly exit when user closes window [X]
    window_manager::wait_for_window_and_monitor();
}

fn launch_browser_window(app_url: &str) {
    let edge_paths = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ];
    let chrome_paths = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ];

    let local_app_data = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| r"C:\Users\Default\AppData\Local".to_string());
    let profile_dir = format!(r"{}\EqualizerFDCraft\profile", local_app_data);
    let default_dir = format!(r"{}\Default", profile_dir);
    let _ = std::fs::create_dir_all(&default_dir);

    // Clean up any stale profile lockfiles to prevent Chromium "Error code: 32"
    let lock1 = format!(r"{}\lockfile", profile_dir);
    let lock2 = format!(r"{}\Default\lockfile", profile_dir);
    if Path::new(&lock1).exists() || Path::new(&lock2).exists() {
        window_manager::kill_app_browser_processes();
        let _ = std::fs::remove_file(&lock1);
        let _ = std::fs::remove_file(&lock2);
    }

    // Purge stale favicon and hub app caches only when app version changes
    let icon_cache_marker = format!(r"{}\.icon_cache_version", profile_dir);
    let cur_ver = env!("CARGO_PKG_VERSION");
    let cache_fresh = std::fs::read_to_string(&icon_cache_marker)
        .map(|s| s.trim() == cur_ver)
        .unwrap_or(false);
    if !cache_fresh {
        let _ = std::fs::remove_file(format!(r"{}\Favicons", default_dir));
        let _ = std::fs::remove_file(format!(r"{}\Favicons-journal", default_dir));
        let _ = std::fs::remove_file(format!(r"{}\HubApps Icons", default_dir));
        let _ = std::fs::remove_file(format!(r"{}\HubApps Icons-journal", default_dir));
        let _ = std::fs::write(&icon_cache_marker, cur_ver);
    }

    let first_run_file = format!(r"{}\FirstLaunchAfterInstallation", profile_dir);
    if !Path::new(&first_run_file).exists() {
        let _ = std::fs::write(&first_run_file, b"");
    }
    let pref_file = format!(r"{}\Preferences", default_dir);
    if !Path::new(&pref_file).exists() {
        let default_pref = serde_json::json!({
            "browser": {
                "has_seen_welcome_page": true,
                "check_default_browser": false
            },
            "distribution": {
                "skip_first_run_ui": true,
                "import_bookmarks": false,
                "import_history": false,
                "import_search_engine": false,
                "make_chrome_default": false
            }
        });
        let _ = std::fs::write(&pref_file, default_pref.to_string());
    }

    let app_arg = format!("--app={}", app_url);
    let profile_arg = format!("--user-data-dir={}", profile_dir);

    let window_args = [
        app_arg.as_str(),
        profile_arg.as_str(),
        "--window-size=1280,820",
        "--class=EqualizerFDCraft",
        "--app-id=EqualizerFDCraft",
        "--force-light-mode",
        "--blink-settings=forceDarkMode=0",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-mode",
        "--disable-features=msEdgeStartupBoost,msEdgeStartupBoostUserOptIn,Translate,OptimizationHints,MediaRouter,EdgeShare,SidePanel,ReadAloud,msEdgeWebWidget",
        "--disable-extensions",
        "--disable-component-update",
        "--disable-default-apps",
        "--disable-popup-blocking",
        "--disable-pinch",
        "--overscroll-history-navigation=0",
        "--no-proxy-server",
        "--disable-background-networking",
        "--disable-sync",
        "--disable-domain-reliability",
        "--disable-client-side-phishing-detection",
        "--dns-prefetch-disable",
        "--no-pings",
        "--disable-offline-auto-reload",
        "--disable-offline-auto-reload-visible-only",
    ];

    for path in edge_paths.iter().chain(chrome_paths.iter()) {
        if Path::new(path).exists() {
            let res = Command::new(path)
                .args(&window_args)
                .spawn();
            if res.is_ok() {
                return;
            }
        }
    }
}

fn install_driver_hooks() {
    println!("===========================================================");
    println!("  [ResonaDSP Driver Hook Manager]");
    println!("===========================================================");

    let devices = [
        "{7da7fc22-59d9-45e2-b9ca-6c007f3faabe}",
        "{7547e798-7249-44e5-8334-66eca33d19ab}",
    ];

    for guid in devices {
        if let Err(e) = devices::install_endpoint_hook(guid, "Capture", "ALL") {
            eprintln!("[Auto-Healing Guard] Failed to hook {}: {}", guid, e);
        }
    }

    devices::restart_audio_engine();
    println!("[ResonaDSP Driver Hook Manager] Native ResonaAPO.dll hooks installed successfully!");
}

fn print_help() {
    println!("===========================================================");
    println!("Equalizer FD CRAFT Studio & DSP Engine (Windows)");
    println!("===========================================================");
    println!("Usage:");
    println!("  EqualizerFD-Craft.exe                      # Launch desktop application window");
    println!("  EqualizerFD-Craft.exe editor               # Same as above");
    println!("  EqualizerFD-Craft.exe install-hooks        # Install APO driver hooks (elevated)");
    println!("  EqualizerFD-Craft.exe devices [Render|Capture] # Enumerate audio endpoints & APO status");
    println!("  EqualizerFD-Craft.exe backup <guid> <type> # Export .reg backup of device FxProperties");
    println!("  EqualizerFD-Craft.exe bench [config] [sec] # Run eq_apo_core DSP benchmark");
    println!("  EqualizerFD-Craft.exe bench --full [sec] [config] # Run full ResonaDspEngine + AI benchmark");
    println!("  EqualizerFD-Craft.exe parse <config_path>  # Parse config and dump AST");
    println!("  EqualizerFD-Craft.exe response <config>    # Export frequency response curve JSON");
    println!("===========================================================");
}

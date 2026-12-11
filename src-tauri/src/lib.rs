//! MyEasyRecorder — Rust core.
//!
//! Module map:
//! * `capture`    – screen / window / region capture (ScreenCaptureKit on macOS) + system audio
//! * `camera`     – webcam capture
//! * `audio`      – microphone capture, level metering, WAV sinks
//! * `compositor` – layout model, scene geometry, transitions, CPU renderer
//! * `tracking`   – smart mouse-following viewport for social formats
//! * `recorder`   – session state machine + real-time compositor/encoder loop
//! * `segments`   – checkpoint model and session manifest
//! * `encoder`    – ffmpeg discovery, hardware encoders, live segment encoder, mux
//! * `export`     – final MP4 generation
//! * `storage`    – on-disk layout of sessions and exports
//! * `commands`   – Tauri commands (events are emitted from `recorder` / `export`)

mod audio;
mod backgrounds;
mod camera;
mod camera_fx;
mod capture;
mod commands;
mod compositor;
mod encoder;
mod error;
mod export;
mod face;
mod frame;
mod laser;
mod laser_overlay;
mod mini;
mod platform;
mod recorder;
mod relayout;
mod segments;
mod selftest;
mod storage;
mod tracking;
mod tracks;

#[cfg(test)]
mod pipeline_tests;
#[cfg(test)]
mod perf_bench;

use std::sync::Arc;
use tauri::Manager;

pub fn run() {
    let context = tauri::generate_context!();
    storage::set_app_name(&context.package_info().name);
    init_logging();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            if let Some(main) = app.get_webview_window("main") {
                let _ = main.set_title(storage::app_name());
            }
            if let Ok(dir) = app.path().resource_dir() {
                face::detection::set_resource_dir(dir);
            }
            let engine = recorder::Engine::new(app.handle().clone());
            app.manage(engine.clone());
            app.manage(Arc::new(export::ExportManager::default()));
            app.manage(Arc::new(relayout::RelayoutManager::default()));
            app.manage(mini::MiniState::default());
            let _ = storage::ensure_dirs();
            // Allow the webview to play checkpoint files and show thumbnails.
            let _ = app.asset_protocol_scope().allow_directory(storage::base_dir(), true);
            laser_overlay::create(app.handle());
            laser_overlay::spawn(app.handle().clone());
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                engine.initialize();
                let mini_flag = storage::base_dir().join("minitest.flag");
                if mini_flag.exists() && std::fs::remove_file(&mini_flag).is_ok() {
                    selftest::mini_check(handle);
                }
                let mode_flag = storage::base_dir().join("modetest.flag");
                if mode_flag.exists() && std::fs::remove_file(&mode_flag).is_ok() {
                    selftest::mode_switch_check(engine.clone());
                }
                let face_flag = storage::base_dir().join("facetest.flag");
                if face_flag.exists() && std::fs::remove_file(&face_flag).is_ok() {
                    selftest::face_check(engine.clone());
                }
                let bg_flag = storage::base_dir().join("camerabgtest.flag");
                if bg_flag.exists() && std::fs::remove_file(&bg_flag).is_ok() {
                    selftest::camera_bg_check(engine.clone());
                }
                let perf_flag = storage::base_dir().join("perftest.flag");
                if perf_flag.exists() && std::fs::remove_file(&perf_flag).is_ok() {
                    selftest::perf_check(engine.clone());
                }
                let laser_flag = storage::base_dir().join("lasertest.flag");
                if laser_flag.exists() && std::fs::remove_file(&laser_flag).is_ok() {
                    selftest::laser_check(engine.clone());
                }
                let flag = storage::base_dir().join("selftest.flag");
                let flagged = flag.exists() && std::fs::remove_file(&flag).is_ok();
                if flagged || std::env::var("MERO_SELFTEST").is_ok_and(|v| v == "1") {
                    selftest::run(engine);
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_environment,
            commands::request_screen_permission,
            commands::get_permissions,
            commands::request_media_permission,
            commands::relaunch_app,
            commands::list_sources,
            commands::configure,
            commands::sources_status,
            commands::set_layout,
            commands::set_tracking,
            commands::start_preview,
            commands::stop_preview,
            commands::screen_snapshot,
            commands::start_recording,
            commands::pause_recording,
            commands::resume_recording,
            commands::stop_recording,
            commands::recorder_status,
            commands::list_sessions,
            commands::get_session,
            commands::session_dir,
            commands::rename_session,
            commands::delete_session,
            commands::delete_segment,
            commands::reorder_segments,
            commands::trim_segment,
            commands::start_export,
            commands::cancel_export,
            commands::relayout_preview,
            commands::relayout_segment,
            commands::revert_segment_layout,
            commands::import_background,
            commands::list_backgrounds,
            commands::delete_background,
            commands::set_mini_mode,
            commands::set_mini_expanded,
            commands::set_face_settings,
            commands::face_status,
            commands::calibrate_face,
            commands::list_avatars,
            commands::save_avatar,
            commands::delete_avatar,
            commands::import_avatar,
            commands::export_avatar,
            commands::render_avatar,
            commands::avatar_from_face,
        ])
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    close_main(window.app_handle());
                }
            }
        })
        .build(context)
        .expect("error while building MyEasyRecorder")
        .run(|app, event| {
            // Clicking the Dock icon brings the hidden main window back.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                show_main(app);
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}

/// The close button. On macOS the app keeps running with the window hidden, as Mac apps do;
/// clicking the Dock icon shows it again (a recording in progress carries on). Elsewhere the
/// app quits, after finishing any recording, since nothing would be left to reopen it from.
fn close_main(app: &tauri::AppHandle) {
    let Some(win) = app.get_webview_window("main") else { return };
    #[cfg(target_os = "macos")]
    {
        use tauri::Emitter;
        let _ = app.emit("app://visibility", false);
        // Let go of the camera, microphone and screen while nobody can see the window. A
        // recording keeps them; they are released when it finishes, if still closed.
        if let Some(engine) = app.try_state::<Arc<recorder::Engine>>() {
            let engine = engine.inner().clone();
            let w = win.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(300));
                while engine.is_capturing() && !w.is_visible().unwrap_or(true) {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                if !w.is_visible().unwrap_or(true) {
                    engine.suspend_sources();
                }
            });
        }
        if win.is_fullscreen().unwrap_or(false) {
            // Hiding a full-screen window leaves an empty Space behind: leave full screen first.
            let _ = win.set_fullscreen(false);
            std::thread::spawn(move || {
                let t = std::time::Instant::now();
                while win.is_fullscreen().unwrap_or(false) && t.elapsed() < std::time::Duration::from_secs(3) {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                std::thread::sleep(std::time::Duration::from_millis(700));
                let _ = win.hide();
            });
        } else {
            let _ = win.hide();
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = win.hide();
        let app = app.clone();
        std::thread::spawn(move || {
            if let Some(engine) = app.try_state::<Arc<recorder::Engine>>() {
                use recorder::RecorderState as S;
                if matches!(engine.state(), S::Recording | S::Paused) {
                    let _ = engine.stop();
                }
                let t = std::time::Instant::now();
                while matches!(engine.state(), S::Preparing | S::Recording | S::Pausing | S::Paused | S::Resuming | S::Stopping | S::Processing)
                    && t.elapsed() < std::time::Duration::from_secs(60)
                {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            app.exit(0);
        });
    }
}

#[cfg(target_os = "macos")]
fn show_main(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
    use tauri::Emitter;
    let _ = app.emit("app://visibility", true);
    if let Some(engine) = app.try_state::<Arc<recorder::Engine>>() {
        let engine = engine.inner().clone();
        std::thread::spawn(move || {
            if let Err(e) = engine.resume_sources() {
                log::warn!("reopening capture devices failed: {e}");
            }
        });
    }
}

/// Log to stderr and to `<data>/logs/mero-recorder.log` (rotated once per launch).
fn init_logging() {
    struct Tee(Option<std::fs::File>);
    impl std::io::Write for Tee {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let _ = std::io::stderr().write_all(buf);
            if let Some(f) = self.0.as_mut() {
                let _ = f.write_all(buf);
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            if let Some(f) = self.0.as_mut() {
                let _ = f.flush();
            }
            Ok(())
        }
    }
    let dir = storage::base_dir().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("mero-recorder.log");
    let _ = std::fs::rename(&path, dir.join("mero-recorder.previous.log"));
    let file = std::fs::File::create(&path).ok();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,mero_recorder_lib=debug"))
        .target(env_logger::Target::Pipe(Box::new(Tee(file))))
        .init();
}

//! Mero Recorder — Rust core.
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

use std::sync::Arc;
use tauri::Manager;

pub fn run() {
    init_logging();

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running Mero Recorder");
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

//! Mini recorder: shrinks the main window into a small floating control bar so the screen can
//! be recorded without the studio in the way.
//!
//! It is the same window, so self-exclusion keeps working: ScreenCaptureKit excludes the whole
//! app on macOS, and on Windows the display affinity set on the window carries over.

use crate::error::{AppError, AppResult};
use parking_lot::Mutex;
use std::time::{Duration, Instant};
use tauri::{Emitter, LogicalSize, PhysicalPosition, PhysicalSize, Size, WebviewWindow};

/// Logical size of the floating bar.
pub const MINI_WIDTH: f64 = 480.0;
pub const MINI_HEIGHT: f64 = 60.0;
/// Height with the checkpoint panel open below the bar.
pub const MINI_EXPANDED_HEIGHT: f64 = 214.0;
/// Must match `minWidth` / `minHeight` in tauri.conf.json.
const MIN_WIDTH: f64 = 1120.0;
const MIN_HEIGHT: f64 = 720.0;
/// Gap between the bar and the bottom of the usable screen area (above the Dock / taskbar).
const BOTTOM_MARGIN: f64 = 12.0;

struct Saved {
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    maximized: bool,
    fullscreen: bool,
    /// The checkpoint panel is open above the bar (no room below it).
    panel_above: bool,
}

/// Window bounds to restore when leaving mini mode (None while in full mode).
#[derive(Default)]
pub struct MiniState(Mutex<Option<Saved>>);

/// Poll `done` until it holds or `timeout` passes.
fn wait_until(timeout: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() && start.elapsed() < timeout {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Call off the main thread: it waits for macOS window animations to finish.
pub fn enter(win: &WebviewWindow, state: &MiniState) -> AppResult<()> {
    let mut saved = state.0.lock();
    if saved.is_some() {
        return Ok(());
    }
    let e = |e: tauri::Error| AppError::msg(e.to_string());
    // Leaving full screen or zoom is animated, and a resize issued meanwhile is undone when the
    // animation lands. Wait for the window to settle first.
    let fullscreen = win.is_fullscreen().unwrap_or(false);
    if fullscreen {
        win.set_fullscreen(false).map_err(e)?;
        wait_until(Duration::from_secs(3), || !win.is_fullscreen().unwrap_or(false));
        std::thread::sleep(Duration::from_millis(700));
    }
    let maximized = win.is_maximized().unwrap_or(false);
    let before = (win.outer_position().map_err(e)?, win.inner_size().map_err(e)?);
    if maximized {
        win.unmaximize().map_err(e)?;
        wait_until(Duration::from_secs(2), || !win.is_maximized().unwrap_or(false));
        std::thread::sleep(Duration::from_millis(400));
    }
    *saved = Some(Saved { position: before.0, size: before.1, maximized, fullscreen, panel_above: false });

    set_traffic_lights(win, false);
    win.set_min_size(None::<Size>).map_err(e)?;
    win.set_resizable(false).map_err(e)?;
    win.set_always_on_top(true).map_err(e)?;
    let _ = win.set_visible_on_all_workspaces(true);
    let target = mini_position(win);
    apply_frame(win, MINI_HEIGHT, target)?;
    let _ = win.emit("mini://changed", true);
    Ok(())
}

/// Open or close the checkpoint panel. The bar never moves: the panel opens below it, or above
/// it when there is no room below (the default spot is at the bottom of the screen). Returns
/// whether the panel is above the bar.
pub fn set_expanded(win: &WebviewWindow, state: &MiniState, expanded: bool) -> AppResult<bool> {
    let mut guard = state.0.lock();
    let Some(saved) = guard.as_mut() else { return Ok(false) };
    let e = |e: tauri::Error| AppError::msg(e.to_string());
    let mut pos = win.outer_position().map_err(e)?;
    let scale = win.scale_factor().map_err(e)?;
    let grow = ((MINI_EXPANDED_HEIGHT - MINI_HEIGHT) * scale).round() as i32;
    if expanded {
        let outer = win.outer_size().map_err(e)?;
        let bottom = pos.y + outer.height as i32 + grow;
        let room = win.current_monitor().ok().flatten().map(|m| {
            let area = m.work_area();
            (area.position.y, area.position.y + area.size.height as i32)
        });
        saved.panel_above = room.is_some_and(|(_, area_bottom)| bottom > area_bottom);
        if saved.panel_above {
            pos.y -= grow;
            if let Some((top, _)) = room {
                pos.y = pos.y.max(top);
            }
        }
        apply_frame(win, MINI_EXPANDED_HEIGHT, Some(pos))?;
    } else {
        if std::mem::take(&mut saved.panel_above) {
            pos.y += grow;
        }
        apply_frame(win, MINI_HEIGHT, Some(pos))?;
    }
    Ok(expanded && saved.panel_above)
}

/// Set the bar size and position, then verify and re-apply: a late animation or the OS
/// constraining a still-large frame can override either.
fn apply_frame(win: &WebviewWindow, height: f64, pos: Option<PhysicalPosition<i32>>) -> AppResult<()> {
    let e = |e: tauri::Error| AppError::msg(e.to_string());
    for attempt in 0..10 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(150));
            if frame_is(win, height, pos) {
                return Ok(());
            }
            log::info!("mini: frame not applied yet, re-applying (attempt {attempt})");
        }
        win.set_size(LogicalSize::new(MINI_WIDTH, height)).map_err(e)?;
        if let Some(p) = pos {
            win.set_position(p).map_err(e)?;
        }
    }
    if !frame_is(win, height, pos) {
        log::warn!("mini: window frame not applied ({:?} at {:?})", win.inner_size().ok(), win.outer_position().ok());
    }
    Ok(())
}

fn frame_is(win: &WebviewWindow, height: f64, pos: Option<PhysicalPosition<i32>>) -> bool {
    let scale = win.scale_factor().unwrap_or(1.0);
    let size_ok = win
        .inner_size()
        .map(|s| s.to_logical::<f64>(scale))
        .is_ok_and(|s| (s.width - MINI_WIDTH).abs() < 2.0 && (s.height - height).abs() < 2.0);
    let pos_ok = pos.is_none_or(|p| win.outer_position().is_ok_and(|c| (c.x - p.x).abs() <= 2 && (c.y - p.y).abs() <= 2));
    size_ok && pos_ok
}

/// Bottom-centre of the usable area (above the Dock / taskbar) of the monitor the window is on.
pub fn mini_position(win: &WebviewWindow) -> Option<PhysicalPosition<i32>> {
    let m = win.current_monitor().ok()??;
    let area = m.work_area();
    let scale = m.scale_factor();
    let w = (MINI_WIDTH * scale).round() as i32;
    // Outer frame = bar + any window chrome (none with the overlay title bar, but be exact).
    let chrome = match (win.outer_size(), win.inner_size()) {
        (Ok(o), Ok(i)) => o.height.saturating_sub(i.height) as i32,
        _ => 0,
    };
    let h = (MINI_HEIGHT * scale).round() as i32 + chrome;
    let bottom = area.position.y + area.size.height as i32;
    let y = (bottom - h - (BOTTOM_MARGIN * scale).round() as i32).max(area.position.y);
    Some(PhysicalPosition::new(area.position.x + (area.size.width as i32 - w) / 2, y))
}

/// Call off the main thread (see [`enter`]).
pub fn exit(win: &WebviewWindow, state: &MiniState) -> AppResult<()> {
    let Some(saved) = state.0.lock().take() else { return Ok(()) };
    let e = |e: tauri::Error| AppError::msg(e.to_string());
    let _ = win.set_visible_on_all_workspaces(false);
    win.set_always_on_top(false).map_err(e)?;
    win.set_resizable(true).map_err(e)?;
    win.set_size(saved.size).map_err(e)?;
    win.set_min_size(Some(Size::Logical(LogicalSize::new(MIN_WIDTH, MIN_HEIGHT)))).map_err(e)?;
    win.set_position(saved.position).map_err(e)?;
    set_traffic_lights(win, true);
    if saved.maximized {
        win.maximize().map_err(e)?;
    }
    if saved.fullscreen {
        win.set_fullscreen(true).map_err(e)?;
    }
    win.set_focus().map_err(e)?;
    let _ = win.emit("mini://changed", false);
    Ok(())
}

/// Hide the close/minimise/zoom buttons: they would crowd the tiny bar.
#[cfg(target_os = "macos")]
fn set_traffic_lights(win: &WebviewWindow, visible: bool) {
    use objc2_app_kit::{NSWindow, NSWindowButton};
    let Ok(ptr) = win.ns_window() else { return };
    let ptr = ptr as usize;
    let _ = win.run_on_main_thread(move || {
        // SAFETY: Tauri's NSWindow pointer is valid for the window's lifetime, and AppKit is
        // only touched here on the main thread.
        let ns: &NSWindow = unsafe { &*(ptr as *const NSWindow) };
        for b in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
            if let Some(btn) = ns.standardWindowButton(b) {
                btn.setHidden(!visible);
            }
        }
    });
}

#[cfg(not(target_os = "macos"))]
fn set_traffic_lights(win: &WebviewWindow, visible: bool) {
    // Other platforms draw a native title bar; drop it in mini mode.
    let _ = win.set_decorations(visible);
}

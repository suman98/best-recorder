//! Small OS integration helpers: global cursor state and capture permissions.

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventCreate(source: *const c_void) -> *mut c_void;
        fn CGEventGetLocation(event: *const c_void) -> CGPoint;
        fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// Global cursor location in points, origin at the top-left of the main display.
    /// Does not require Accessibility permission.
    pub fn cursor_position() -> Option<(f64, f64)> {
        unsafe {
            let ev = CGEventCreate(std::ptr::null());
            if ev.is_null() {
                return None;
            }
            let p = CGEventGetLocation(ev);
            CFRelease(ev);
            Some((p.x, p.y))
        }
    }

    pub fn left_button_down() -> bool {
        // kCGEventSourceStateCombinedSessionState = 0, kCGMouseButtonLeft = 0. AppKit's view
        // of the buttons is checked too, in case one source is unavailable.
        let cg = unsafe { CGEventSourceButtonState(0, 0) };
        cg || objc2_app_kit::NSEvent::pressedMouseButtons() & 1 == 1
    }

    pub fn screen_capture_allowed() -> bool {
        unsafe { CGPreflightScreenCaptureAccess() }
    }

    pub fn request_screen_capture() -> bool {
        unsafe { CGRequestScreenCaptureAccess() }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use device_query::{DeviceQuery, DeviceState};

    pub fn cursor_position() -> Option<(f64, f64)> {
        let s = DeviceState::new();
        let (x, y) = s.get_mouse().coords;
        Some((x as f64, y as f64))
    }

    pub fn left_button_down() -> bool {
        let s = DeviceState::new();
        s.get_mouse().button_pressed.get(1).copied().unwrap_or(false)
    }

    pub fn screen_capture_allowed() -> bool {
        true
    }

    pub fn request_screen_capture() -> bool {
        true
    }
}

pub use imp::*;

pub fn platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

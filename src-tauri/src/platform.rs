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

    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {}

    /// `AVMediaTypeVideo` / `AVMediaTypeAudio` string values.
    fn media_type(kind: super::MediaKind) -> objc2::rc::Retained<objc2_foundation::NSString> {
        objc2_foundation::NSString::from_str(match kind {
            super::MediaKind::Camera => "vide",
            super::MediaKind::Microphone => "soun",
        })
    }

    pub fn media_permission(kind: super::MediaKind) -> super::PermissionState {
        use super::PermissionState as P;
        let Some(cls) = objc2::runtime::AnyClass::get(c"AVCaptureDevice") else { return P::Unsupported };
        let mt = media_type(kind);
        // AVAuthorizationStatus: 0 notDetermined, 1 restricted, 2 denied, 3 authorized.
        let status: isize = unsafe { objc2::msg_send![cls, authorizationStatusForMediaType: &*mt] };
        match status {
            3 => P::Granted,
            2 => P::Denied,
            1 => P::Restricted,
            _ => P::NotDetermined,
        }
    }

    /// Shows the system prompt when the user has not decided yet and waits for the answer.
    /// Returns the resulting state; a decided state is returned unchanged.
    pub fn request_media_permission(kind: super::MediaKind) -> super::PermissionState {
        use super::PermissionState as P;
        let current = media_permission(kind);
        if current != P::NotDetermined {
            return current;
        }
        let Some(cls) = objc2::runtime::AnyClass::get(c"AVCaptureDevice") else { return P::Unsupported };
        let mt = media_type(kind);
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        let block = block2::RcBlock::new(move |granted: objc2::runtime::Bool| {
            let _ = tx.send(granted.as_bool());
        });
        unsafe {
            let _: () = objc2::msg_send![cls, requestAccessForMediaType: &*mt, completionHandler: &*block];
        }
        let _ = rx.recv_timeout(std::time::Duration::from_secs(300));
        media_permission(kind)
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

    pub fn media_permission(_kind: super::MediaKind) -> super::PermissionState {
        super::PermissionState::Granted
    }

    pub fn request_media_permission(kind: super::MediaKind) -> super::PermissionState {
        media_permission(kind)
    }
}

pub use imp::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaKind {
    Camera,
    Microphone,
}

/// OS privacy permission state. On platforms without a permission gate everything is granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionState {
    Granted,
    Denied,
    /// Blocked by device policy (MDM / parental controls); the user cannot change it.
    Restricted,
    /// The user has not been asked yet: requesting shows the system prompt.
    NotDetermined,
    Unsupported,
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    /// macOS cannot tell "never asked" from "denied" for Screen Recording, so this is only
    /// `granted` or `denied`.
    pub screen: PermissionState,
    pub camera: PermissionState,
    pub microphone: PermissionState,
}

pub fn permissions() -> Permissions {
    Permissions {
        screen: if screen_capture_allowed() { PermissionState::Granted } else { PermissionState::Denied },
        camera: media_permission(MediaKind::Camera),
        microphone: media_permission(MediaKind::Microphone),
    }
}

pub fn platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn permission_queries_do_not_panic() {
        let p = super::permissions();
        eprintln!("{p:?}");
    }
}

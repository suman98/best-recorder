//! Small OS integration helpers: global cursor state, capture permissions, and keeping the
//! capture pipeline at full speed (thread priority, no App Nap while recording).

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

#[cfg(target_os = "macos")]
mod perf {
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

    extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    const QOS_CLASS_USER_INITIATED: u32 = 0x19;

    pub fn set_thread_role(role: super::ThreadRole) {
        let class = match role {
            super::ThreadRole::Realtime => QOS_CLASS_USER_INTERACTIVE,
            super::ThreadRole::Capture => QOS_CLASS_USER_INITIATED,
        };
        // SAFETY: plain libSystem call on the current thread.
        unsafe { pthread_set_qos_class_self_np(class, 0) };
    }

    pub struct KeepAwake(Retained<ProtocolObject<dyn NSObjectProtocol>>);
    // SAFETY: NSProcessInfo activities may be ended from any thread.
    unsafe impl Send for KeepAwake {}
    unsafe impl Sync for KeepAwake {}

    impl KeepAwake {
        pub fn begin(reason: &str) -> Self {
            let opts = NSActivityOptions::UserInitiated | NSActivityOptions::LatencyCritical | NSActivityOptions::IdleDisplaySleepDisabled;
            let token = NSProcessInfo::processInfo().beginActivityWithOptions_reason(opts, &NSString::from_str(reason));
            Self(token)
        }
    }

    impl Drop for KeepAwake {
        fn drop(&mut self) {
            // SAFETY: the token came from beginActivityWithOptions:reason:.
            unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod perf {
    pub fn set_thread_role(_role: super::ThreadRole) {}

    pub struct KeepAwake;

    impl KeepAwake {
        pub fn begin(_reason: &str) -> Self {
            KeepAwake
        }
    }
}

/// How urgently a pipeline thread must run.
#[derive(Clone, Copy, Debug)]
pub enum ThreadRole {
    /// Paces the output (compositor, encoder feeds): a late wake-up is a dropped frame.
    Realtime,
    /// Produces input (camera, effects, source tracks).
    Capture,
}

/// Raise the current thread's scheduling class so macOS keeps it on performance cores even
/// when the app is in the background (it usually is while recording other apps).
pub use perf::set_thread_role;

/// While held, macOS neither naps the app (which throttles its timers and threads when its
/// window is hidden or in the background) nor sleeps the display or system.
pub use perf::KeepAwake;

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

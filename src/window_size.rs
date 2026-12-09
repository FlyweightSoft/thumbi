//! Resizing the main window between its two shapes: the small welcome
//! window and the large workspace. On macOS the window keeps its centre and
//! animates, as a native app does; elsewhere it just takes the new size.

use gpui_kit::*;

/// Welcome window (the launcher).
pub const WELCOME: (f32, f32) = (1000., 640.);
/// Workspace window when no earlier size is known.
pub const WORKSPACE: (f32, f32) = (1200., 800.);

/// Give the window a new content size. Call from a window update; the
/// change itself happens right after it (AppKit redraws while it resizes,
/// which must not happen inside an update).
pub fn animate_to(window: &mut Window, cx: &mut App, to: Size<Pixels>) {
    #[cfg(target_os = "macos")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let view = match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::AppKit(h)) => h.ns_view.as_ptr() as usize,
            _ => 0,
        };
        if view != 0 {
            let (w, h) = (
                f64::from(f32::from(to.width)),
                f64::from(f32::from(to.height)),
            );
            cx.spawn(async move |_| mac::set_content_size(view, w, h, false))
                .detach();
            return;
        }
    }
    let _ = cx;
    window.resize(to);
}

/// Give the window a new content height, its top edge and width staying
/// where they are: a form that gains or loses rows grows downwards, as a
/// native sheet does. Animated on macOS; elsewhere the size just changes.
pub fn animate_height(window: &mut Window, cx: &mut App, height: Pixels) {
    let to = size(window.viewport_size().width, height);
    #[cfg(target_os = "macos")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let view = match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::AppKit(h)) => h.ns_view.as_ptr() as usize,
            _ => 0,
        };
        if view != 0 {
            let (w, h) = (
                f64::from(f32::from(to.width)),
                f64::from(f32::from(to.height)),
            );
            cx.spawn(async move |_| mac::set_content_size(view, w, h, true))
                .detach();
            return;
        }
    }
    let _ = cx;
    window.resize(to);
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::NSRect;

    /// Resize the view's window, kept on its screen: around its centre, or
    /// with `pin_top` downwards from a top edge that stays put.
    pub fn set_content_size(view: usize, width: f64, height: f64, pin_top: bool) {
        let view = view as *mut AnyObject;
        // SAFETY: called on the main thread (a GPUI foreground task) with the
        // content view of a live window; a window closed meanwhile yields nil
        // below. The messages are plain NSView / NSWindow / NSScreen getters
        // and `setFrame:display:animate:`.
        unsafe {
            let window: *mut AnyObject = msg_send![view, window];
            if window.is_null() {
                return;
            }
            let frame: NSRect = msg_send![window, frame];
            let content: NSRect = msg_send![window, contentRectForFrameRect: frame];
            let (dw, dh) = (width - content.size.width, height - content.size.height);
            let mut to = frame;
            to.size.width += dw;
            to.size.height += dh;
            to.origin.x -= dw / 2.;
            // AppKit measures from the bottom-left corner.
            to.origin.y -= if pin_top { dh } else { dh / 2. };
            let screen: *mut AnyObject = msg_send![window, screen];
            if !screen.is_null() {
                let area: NSRect = msg_send![screen, visibleFrame];
                to.size.width = to.size.width.min(area.size.width);
                to.size.height = to.size.height.min(area.size.height);
                let (max_x, max_y) = (
                    area.origin.x + area.size.width - to.size.width,
                    area.origin.y + area.size.height - to.size.height,
                );
                to.origin.x = to.origin.x.clamp(area.origin.x, max_x.max(area.origin.x));
                to.origin.y = to.origin.y.clamp(area.origin.y, max_y.max(area.origin.y));
            }
            let _: () = msg_send![window, setFrame: to, display: true, animate: true];
        }
    }
}

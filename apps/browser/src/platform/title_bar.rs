//! The strip along the top of the window that holds the tabs.

use winit::window::{Window, WindowAttributes};

/// Where the toolbar can draw, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitleBar {
    pub height: f32,
    /// Space on the left taken by the system's window buttons.
    pub inset: f32,
}

impl Default for TitleBar {
    fn default() -> Self {
        Self { height: 46.0, inset: 12.0 }
    }
}

/// On macOS the toolbar is drawn in the title bar itself. Elsewhere the window
/// keeps the system's title bar, and the toolbar goes under it.
#[cfg(not(target_os = "macos"))]
mod system {
    use super::{TitleBar, Window, WindowAttributes};

    pub fn attributes(attributes: WindowAttributes) -> WindowAttributes {
        attributes
    }

    pub fn install(_: &Window) {}

    pub fn update(_: &Window) {}

    pub fn measure(_: &Window) -> TitleBar {
        TitleBar::default()
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::{TitleBar, Window, WindowAttributes};
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly, Message};
    use objc2_app_kit::{
        NSColorSpace, NSEvent, NSScreen, NSToolbar, NSView, NSWindow, NSWindowButton, NSWindowToolbarStyle,
    };
    use winit::platform::macos::WindowAttributesExtMacOS;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    pub fn attributes(attributes: WindowAttributes) -> WindowAttributes {
        attributes.with_titlebar_transparent(true).with_title_hidden(true).with_fullsize_content_view(true)
    }

    pub fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
        ns_view(window)?.window()
    }

    /// The view that winit draws a window in.
    #[allow(unsafe_code)]
    pub fn ns_view(window: &Window) -> Option<Retained<NSView>> {
        // AppKit objects may only be touched on the main thread.
        MainThreadMarker::new()?;
        let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else { return None };
        // SAFETY: winit documents this as a pointer to its live NSView, which
        // `window` keeps alive for the duration of this call.
        let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
        Some(view.retain())
    }

    /// An empty toolbar makes the title bar taller and centers the window
    /// buttons in it. Declaring our colors to be sRGB leaves converting them
    /// for the display to the GPU; it takes longer than drawing on the CPU.
    pub fn install(window: &Window) {
        if let (Some(window), Some(main)) = (ns_window(window), MainThreadMarker::new()) {
            // macOS would write down the titles of pages, private ones as well,
            // to open the windows again, which the browser does itself.
            window.setRestorable(false);
            window.setToolbar(Some(&NSToolbar::init(NSToolbar::alloc(main))));
            window.setColorSpace(Some(&NSColorSpace::sRGBColorSpace()));
            window.setToolbarStyle(NSWindowToolbarStyle::UnifiedCompact);
        }
    }

    /// In full screen, the toolbar would be a bar of its own over the tabs.
    pub fn update(window: &Window) {
        let Some(native) = ns_window(window) else { return };
        match (window.fullscreen().is_some(), native.toolbar().is_some()) {
            (true, true) => native.setToolbar(None),
            (false, false) => install(window),
            _ => {}
        }
    }

    /// Where the mouse is on the screen, from the top left of the first one.
    /// Events only tell where it was in a window, which may have moved since.
    pub fn pointer() -> Option<(f64, f64)> {
        let screens = NSScreen::screens(MainThreadMarker::new()?);
        let at = NSEvent::mouseLocation();
        Some((at.x, screens.firstObject()?.frame().size.height - at.y))
    }

    /// Where the mouse is in a window. Nothing tells that while files are dragged
    /// from elsewhere.
    pub fn pointer_in(window: &Window) -> Option<(f32, f32)> {
        let (x, y) = pointer()?;
        let corner = window.inner_position().ok()?.to_logical::<f64>(window.scale_factor());
        Some(((x - corner.x) as f32, (y - corner.y) as f32))
    }

    /// Whether anyone can see a window. It still hears of the mouse if not, as
    /// long as a button is pressed.
    pub fn set_seen(window: &Window, is_seen: bool) {
        if let Some(window) = ns_window(window) {
            window.setAlphaValue(if is_seen { 1.0 } else { 0.0 });
        }
    }

    pub fn measure(window: &Window) -> TitleBar {
        let fallback = TitleBar::default();
        // The buttons are hidden with the title bar in full screen.
        if window.fullscreen().is_some() {
            return fallback;
        }
        let button = ns_window(window).and_then(|w| {
            let button = w.standardWindowButton(NSWindowButton::ZoomButton)?;
            let frame = button.convertRect_toView(button.bounds(), None);
            Some((frame, w.frame().size.height))
        });
        let Some((frame, window_height)) = button else { return fallback };
        // Window coordinates start at the bottom left.
        let center = window_height - (frame.origin.y + frame.size.height / 2.0);
        TitleBar {
            height: (center as f32 * 2.0).clamp(36.0, 60.0),
            inset: (frame.origin.x + frame.size.width) as f32 + 18.0,
        }
    }
}

pub use system::{attributes, install, measure, update};
#[cfg(target_os = "macos")]
pub use system::{ns_view, ns_window, pointer, pointer_in, set_seen};

#[cfg(not(target_os = "macos"))]
pub fn pointer_in(_: &Window) -> Option<(f32, f32)> {
    None
}

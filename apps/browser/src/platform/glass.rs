//! A native glass backdrop behind the browser's own window surface.

use super::title_bar::ns_view;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly, available, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions as Resize, NSColor, NSGlassEffectView, NSGlassEffectViewStyle, NSView,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectView, NSWorkspace,
};
use objc2_foundation::NSPoint;
use winit::window::Window;

define_class!(
    // SAFETY: A main-thread NSView with no additional state. Hit testing
    // passes through the whole decoration, including AppKit's glass subviews.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "SpookGlassBackdrop"]
    struct Backdrop;

    #[allow(unsafe_code)]
    impl Backdrop {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

pub(super) struct Glass {
    backdrop: Retained<Backdrop>,
    background: Retained<NSColor>,
    opaque: bool,
}

impl Glass {
    pub fn allowed(window: &Window) -> bool {
        if !available!(macos = 26.0) || window.fullscreen().is_some() {
            return false;
        }
        let workspace = NSWorkspace::sharedWorkspace();
        !workspace.accessibilityDisplayShouldReduceTransparency()
            && !workspace.accessibilityDisplayShouldIncreaseContrast()
            && std::env::var_os("SPOOK_NO_GLASS").is_none_or(|value| value != "1")
    }

    #[allow(unsafe_code)]
    pub fn install(window: &Window) -> Option<Self> {
        let main = MainThreadMarker::new()?;
        let root = ns_view(window)?;
        let native = root.window()?;
        let view = Backdrop::alloc(main).set_ivars(());
        // SAFETY: NSView's designated initializer, on the main thread.
        let backdrop: Retained<Backdrop> = unsafe { msg_send![super(view), initWithFrame: root.bounds()] };
        let resize = Resize::ViewWidthSizable | Resize::ViewHeightSizable;
        backdrop.setAutoresizingMask(resize);
        backdrop.setWantsLayer(true);
        // Give the glass actual content from behind the window to refract.
        // The opaque browser surface is above both views.
        let desktop = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(main), backdrop.bounds());
        desktop.setMaterial(NSVisualEffectMaterial::Sidebar);
        desktop.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        desktop.setAutoresizingMask(resize);
        backdrop.addSubview(&desktop);
        let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(main), backdrop.bounds());
        glass.setStyle(NSGlassEffectViewStyle::Clear);
        glass.setCornerRadius(18.0);
        glass.setAutoresizingMask(resize);
        backdrop.addSubview(&glass);
        let background = native.backgroundColor();
        let opaque = native.isOpaque();
        native.setOpaque(false);
        native.setBackgroundColor(Some(&NSColor::clearColor()));
        root.addSubview(&backdrop);
        Some(Self { backdrop, background, opaque })
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        if let Some(window) = self.backdrop.window() {
            window.setBackgroundColor(Some(&self.background));
            window.setOpaque(self.opaque);
        }
        self.backdrop.removeFromSuperview();
    }
}

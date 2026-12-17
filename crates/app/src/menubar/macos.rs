//! The native half of the menu bar item (macOS only, AppKit through objc2).
//!
//! GPUI 0.3 has no API for `NSStatusItem`, so this file makes one: a
//! template icon in the menu bar whose clicks call back into Rust with
//! where the icon sits ([`Anchor`]), so the GPUI popover window can open
//! right under it. [`style_popover`] dresses that window like a popover
//! (rounded corners, no window buttons).
//!
//! Kept free of GPUI types (only `layout.rs` beside it) so it can be
//! type-checked for `aarch64-apple-darwin` on its own.

use std::cell::RefCell;
use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSImage, NSStatusBar, NSStatusBarButton, NSStatusItem, NSVariableStatusItemLength, NSView,
    NSWindowButton,
};
use objc2_foundation::{NSNumber, NSObject, NSObjectProtocol, NSString};

use super::layout::{Anchor, anchor_from_frames};

type ClickHandler = Box<dyn Fn(Anchor)>;

struct TargetIvars {
    on_click: RefCell<Option<ClickHandler>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; no Drop impl.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FujiStatusItemTarget"]
    #[ivars = TargetIvars]
    struct StatusTarget;

    unsafe impl NSObjectProtocol for StatusTarget {}

    impl StatusTarget {
        #[unsafe(method(statusItemClicked:))]
        fn status_item_clicked(&self, sender: &NSStatusBarButton) {
            let Some(anchor) = anchor_of(sender) else {
                return;
            };
            if let Some(f) = self.ivars().on_click.borrow().as_ref() {
                f(anchor);
            }
        }
    }
);

impl StatusTarget {
    fn new(mtm: MainThreadMarker, on_click: ClickHandler) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetIvars {
            on_click: RefCell::new(Some(on_click)),
        });
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

/// The installed menu bar item. Dropping it removes the icon.
pub struct StatusItem {
    item: Retained<NSStatusItem>,
    _target: Retained<StatusTarget>,
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

/// Adds the icon to the menu bar. `on_click` runs on the main thread with
/// the icon's position. `None` when not on the main thread.
pub fn install(tooltip: &str, on_click: impl Fn(Anchor) + 'static) -> Option<StatusItem> {
    let mtm = MainThreadMarker::new()?;
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let target = StatusTarget::new(mtm, Box::new(on_click));
    let button = item.button(mtm)?;
    let description = NSString::from_str("Fuji");
    // A mountain for Fuji; the branch glyph where the symbol is missing.
    let image = ["mountain.2.fill", "arrow.triangle.branch"]
        .iter()
        .find_map(|name| {
            NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str(name),
                Some(&description),
            )
        });
    match image {
        Some(image) => {
            image.setTemplate(true);
            button.setImage(Some(&image));
        }
        None => button.setTitle(&description),
    }
    button.setToolTip(Some(&NSString::from_str(tooltip)));
    // SAFETY: `target` outlives the button's use of it (kept in StatusItem,
    // which removes the item on drop); the selector exists on the target.
    unsafe {
        button.setTarget(Some(&target));
        button.setAction(Some(sel!(statusItemClicked:)));
    }
    Some(StatusItem {
        item,
        _target: target,
    })
}

/// The icon's place on its screen, or `None` while it isn't on one.
fn anchor_of(button: &NSStatusBarButton) -> Option<Anchor> {
    let window = button.window()?;
    let screen = window.screen()?;
    let frame = window.frame();
    let screen_frame = screen.frame();
    let display_id = screen_number(&screen)?;
    Some(anchor_from_frames(
        display_id,
        (frame.origin.x, frame.origin.y, frame.size.width),
        (
            screen_frame.origin.x,
            screen_frame.origin.y,
            screen_frame.size.width,
            screen_frame.size.height,
        ),
    ))
}

fn screen_number(screen: &objc2_app_kit::NSScreen) -> Option<u32> {
    let description = screen.deviceDescription();
    let key = NSString::from_str("NSScreenNumber");
    // SAFETY: deviceDescription maps NSString keys to objects.
    let value: Option<Retained<AnyObject>> =
        unsafe { msg_send![&*description, objectForKey: &*key] };
    let number = value?.downcast::<NSNumber>().ok()?;
    Some(number.unsignedIntValue())
}

/// Makes the GPUI window whose content view is `ns_view` look like a
/// popover: rounded corners, a shadow, no close/minimise/zoom buttons.
///
/// # Safety
/// `ns_view` must be the live `NSView` of a window, on the main thread.
pub unsafe fn style_popover(ns_view: *mut c_void, corner_radius: f64) {
    if ns_view.is_null() {
        return;
    }
    // SAFETY: the caller passes a live NSView.
    let view: &NSView = unsafe { &*ns_view.cast::<NSView>() };
    let Some(window) = view.window() else {
        return;
    };
    for b in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(button) = window.standardWindowButton(b) {
            button.setHidden(true);
        }
    }
    if let Some(content) = window.contentView() {
        content.setWantsLayer(true);
        // SAFETY: a layer-backed view has a CALayer; both setters exist on it.
        unsafe {
            let layer: *mut AnyObject = msg_send![&*content, layer];
            if !layer.is_null() {
                let _: () = msg_send![layer, setCornerRadius: corner_radius];
                let _: () = msg_send![layer, setMasksToBounds: true];
            }
        }
    }
    window.setHasShadow(true);
    window.invalidateShadow();
}

//! The Dock icon when Fuji runs as a bare binary (`cargo run`).
//!
//! A bundled `Fuji.app` gets its icon from `Contents/Resources/Fuji.icns`
//! (see `tools/bundle.sh`); macOS only reads that from a bundle, so a bare
//! binary would show the generic executable icon. Source art:
//! `assets/icon/fuji.svg`, rendered by `tools/make-icon.sh`.

/// Sets the Dock icon unless we run from inside an `.app` bundle, where the
/// bundle's own icon (with the system's styling) should win.
#[cfg(target_os = "macos")]
pub fn install() {
    use objc2::{AllocAnyThread as _, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    static PNG: &[u8] = include_bytes!("../assets/icon/fuji-1024.png");

    if in_app_bundle() {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(PNG);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: called on the main thread with a valid image.
    unsafe { app.setApplicationIconImage(Some(&image)) };
}

#[cfg(not(target_os = "macos"))]
pub fn install() {}

#[cfg(target_os = "macos")]
fn in_app_bundle() -> bool {
    std::env::current_exe()
        .map(|exe| exe.to_string_lossy().contains(".app/Contents/MacOS/"))
        .unwrap_or(false)
}

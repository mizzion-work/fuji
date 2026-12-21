//! macOS: links `macos/widget_reload.swift` (WidgetCenter has no C API) so
//! Fuji can ask WidgetKit to reload its widgets; sets `fuji_widget_reload`.
//! Without `swiftc` (a cross-check from Linux) Fuji builds without it.
//!
//! Windows: puts Fuji's icon and version details into `fuji.exe`, so
//! Explorer, the taskbar and the installer's shortcuts show the icon.
//! Nothing happens for other targets. `FUJI_SKIP_WINDOWS_RESOURCES=1`
//! skips it (cross-checks without a resource compiler).

fn main() {
    println!("cargo::rustc-check-cfg=cfg(fuji_widget_reload)");
    macos_widget_reload();
    println!("cargo:rerun-if-changed=assets/icon/fuji.ico");
    println!("cargo:rerun-if-env-changed=FUJI_SKIP_WINDOWS_RESOURCES");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if !windows || std::env::var_os("FUJI_SKIP_WINDOWS_RESOURCES").is_some() {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon/fuji.ico")
        .set("ProductName", "Fuji")
        .set("FileDescription", "Fuji")
        .set("CompanyName", "mizzion-work")
        .set("LegalCopyright", "mizzion-work");
    if let Err(e) = res.compile() {
        panic!("couldn't embed the Windows icon: {e}");
    }
}

/// Compiles the Swift shim into a static library and links it with the
/// Swift runtime macOS ships (/usr/lib/swift); WidgetKit is autolinked.
fn macos_widget_reload() {
    use std::process::Command;
    println!("cargo:rerun-if-changed=macos/widget_reload.swift");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = |cmd: &mut Command| -> Option<String> {
        let o = cmd.output().ok()?;
        o.status
            .success()
            .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let (Some(swiftc), Some(sdk)) = (
        out(Command::new("xcrun").args(["--sdk", "macosx", "--find", "swiftc"])),
        out(Command::new("xcrun").args(["--sdk", "macosx", "--show-sdk-path"])),
    ) else {
        println!("cargo:warning=no swiftc: Fuji's widgets won't reload when agents change");
        return;
    };
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        _ => return,
    };
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let lib = out_dir.join("libfuji_widget_reload.a");
    let status = Command::new(&swiftc)
        .args(["-emit-library", "-static", "-parse-as-library", "-O"])
        .args(["-module-name", "FujiWidgetReload"])
        .args(["-target", &format!("{arch}-apple-macos12.0")])
        .args(["-sdk", &sdk])
        .arg("macos/widget_reload.swift")
        .arg("-o")
        .arg(&lib)
        .status();
    if !status.is_ok_and(|s| s.success()) {
        panic!("swiftc couldn't build macos/widget_reload.swift");
    }
    // swiftc lives in <toolchain>/usr/bin; the compatibility libraries the
    // object asks for live in <toolchain>/usr/lib/swift/macosx.
    let toolchain_lib = std::path::Path::new(&swiftc)
        .parent()
        .and_then(|bin| bin.parent())
        .map(|usr| usr.join("lib/swift/macosx"));
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=fuji_widget_reload");
    if let Some(dir) = toolchain_lib {
        println!("cargo:rustc-link-search=native={}", dir.display());
    }
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    println!("cargo:rustc-link-search=native=/usr/lib/swift");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    println!("cargo:rustc-cfg=fuji_widget_reload");
}

//! Windows: puts Fuji's icon and version details into `fuji.exe`, so
//! Explorer, the taskbar and the installer's shortcuts show the icon.
//! Nothing happens for other targets. `FUJI_SKIP_WINDOWS_RESOURCES=1`
//! skips it (cross-checks without a resource compiler).

fn main() {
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

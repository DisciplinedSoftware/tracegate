//! On Windows, puts the Tracegate icon in `tracegate.exe` (Explorer, the taskbar, a shortcut), with
//! its name and version. Elsewhere nothing: macOS takes its icon from Tracegate.app, Linux from the
//! launcher `install.sh` writes.

fn main() {
    let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/icons/tracegate.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource.set_icon(&icon.to_string_lossy()).set("ProductName", "Tracegate").set("FileDescription", "Tracegate");
    if let Err(e) = resource.compile() {
        panic!("the icon could not be put in the program ({e}): on Windows, the Windows SDK's rc.exe is needed");
    }
}

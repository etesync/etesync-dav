//! Embeds the application icon (and version info) into the Windows executable. macOS gets its icon
//! from the `.app` bundle the release workflow builds (`packaging/macos`).

fn main() {
    #[cfg(windows)]
    {
        let icon = std::path::Path::new("../../assets/ic_launcher.ico");
        println!("cargo:rerun-if-changed={}", icon.display());
        // Not there when building from a source distribution: build without an icon.
        if icon.exists() && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winresource::WindowsResource::new();
            res.set_icon(icon.to_str().unwrap())
                .set("ProductName", "EteSync DAV")
                .set("FileDescription", "EteSync DAV");
            if let Err(e) = res.compile() {
                println!("cargo:warning=not embedding the Windows icon: {e}");
            }
        }
    }
}

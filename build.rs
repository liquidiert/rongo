//! Embeds the app icon and version info into the Windows executable. GPUI's
//! Windows backend loads icon resource #1 for the window and taskbar.

fn main() {
    println!("cargo:rerun-if-changed=assets/rongo.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/rongo.ico") // resource ID 1
            .set("ProductName", "Rongo Compass")
            .set("FileDescription", "Rongo Compass")
            .set("InternalName", "rongo");
        res.compile().expect("failed to embed the Windows icon");
    }
}

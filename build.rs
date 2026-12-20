//! Build script: embeds the app icon and version information in the Windows .exe.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = env!("CARGO_PKG_VERSION");
    let mut res = winres::WindowsResource::new();
    res.set_icon("assets/icon.ico");
    res.set("FileDescription", "Claude Agent Desktop");
    res.set("ProductName", "Claude Agent Desktop");
    res.set("InternalName", "claude-agent-desktop");
    res.set("OriginalFilename", "claude-agent-desktop.exe");
    res.set("FileVersion", version);
    res.set("ProductVersion", version);
    res.set("LegalCopyright", "MIT License");
    if let Err(e) = res.compile() {
        // Without the resource the app still builds, just without an icon.
        println!("cargo:warning=could not embed the Windows resources: {e}");
    }
}

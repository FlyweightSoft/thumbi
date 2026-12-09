// Embed an Info.plist in the bare binary so a `cargo run` build is named
// "Thumbi" in the menu bar (Thumbi.app has its own Info.plist). Name keys only:
// a bundle identifier would make the notification center expect a real bundle.
fn main() {
    // Windows: the app icon, embedded as the exe's first icon resource (the
    // taskbar, Explorer and window title bar use it).
    #[cfg(windows)]
    {
        let ico =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/windows/thumbi.ico");
        println!("cargo:rerun-if-changed={}", ico.display());
        let mut res = winresource::WindowsResource::new();
        res.set_icon(ico.to_str().expect("icon path"));
        res.set("ProductName", "Thumbi");
        res.set("FileDescription", "Thumbi");
        res.compile().expect("embed the Windows icon");
    }
    // The build number GitHub Actions stamps on a release build (the release
    // workflow's run count), shown beside the version; empty for a local build.
    println!("cargo:rerun-if-env-changed=THUMBI_BUILD");
    let build = std::env::var("THUMBI_BUILD").unwrap_or_default();
    let build = build.trim();
    let build = if build.chars().all(|c| c.is_ascii_digit()) {
        build
    } else {
        ""
    };
    println!("cargo:rustc-env=THUMBI_BUILD={build}");
    let plist = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/dev-Info.plist");
    println!("cargo:rerun-if-changed={}", plist.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!(
            "cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}",
            plist.display()
        );
    }
}

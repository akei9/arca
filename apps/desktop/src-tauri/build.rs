fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let sources = ["native/touch_id_keychain.m", "native/touch_id_lifecycle.m"];
        for source in sources {
            println!("cargo:rerun-if-changed={source}");
        }
        for framework in [
            "AppKit",
            "CoreGraphics",
            "Foundation",
            "LocalAuthentication",
            "Security",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        cc::Build::new()
            .files(sources)
            .flag("-fobjc-arc")
            .warnings_into_errors(true)
            .compile("arca_touch_id_keychain");
    }
    tauri_build::build();
}

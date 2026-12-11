fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let source = "native/touch_id_keychain.m";
        println!("cargo:rerun-if-changed={source}");
        for framework in ["Foundation", "LocalAuthentication", "Security"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        cc::Build::new()
            .file(source)
            .flag("-fobjc-arc")
            .warnings_into_errors(true)
            .compile("arca_touch_id_keychain");
    }
    tauri_build::build();
}

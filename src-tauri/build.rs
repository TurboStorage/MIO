fn main() {
    if std::env::var_os("CARGO_FEATURE_GUI").is_none() {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        tauri_build::try_build(tauri_build::Attributes::new()).expect("failed to run tauri-build");
        return;
    }
    // Start as the current user. ETW capture can request a separate elevated launch.
    // Debug builds keep the default manifest so `tauri dev` can run from a normal shell;
    // the app then shows a "Restart as administrator" screen.
    // scripts/rust-test.ps1 sets MAPIO_TEST_NO_ADMIN_MANIFEST so release-mode test binaries can run unelevated.
    println!("cargo:rerun-if-env-changed=MAPIO_TEST_NO_ADMIN_MANIFEST");
    let no_admin = std::env::var_os("MAPIO_TEST_NO_ADMIN_MANIFEST").is_some();
    let release = !no_admin && std::env::var("PROFILE").map(|p| p == "release").unwrap_or(false);
    let mut win = tauri_build::WindowsAttributes::new();
    if release {
        if let Ok(m) = std::fs::read_to_string("mapio.manifest") {
            win = win.app_manifest(&m);
        }
    }
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(win)).expect("failed to run tauri-build");
}

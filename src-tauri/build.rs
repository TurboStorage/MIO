/// The tools built without the window get no resource from tauri-build. Without a manifest that names Windows 10, Windows
/// reports its own driver files to them as version 6.2. The manifest keeps the level asInvoker.
fn embed_tool_manifest() {
    let target = |name: &str| std::env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") != "windows" || target("CARGO_CFG_TARGET_ENV") != "msvc" {
        return;
    }
    let manifest = std::path::Path::new(&target("CARGO_MANIFEST_DIR")).join("mapio.manifest");
    println!("cargo:rerun-if-changed=mapio.manifest");
    for bin in ["mapio-bench", "parity-harness"] {
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFESTINPUT:{}", manifest.display());
        // The level is the one the file names; the linker adds none of its own.
        println!("cargo:rustc-link-arg-bin={bin}=/MANIFESTUAC:NO");
    }
}

fn main() {
    if std::env::var_os("CARGO_FEATURE_GUI").is_none() {
        embed_tool_manifest();
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        tauri_build::try_build(tauri_build::Attributes::new()).expect("failed to run tauri-build");
        return;
    }
    // Start as the current user (the manifest says asInvoker); ETW capture can request a separate elevated launch, and
    // without it the app shows a "Restart as administrator" screen. Every build gets the manifest: it also names Windows 10.
    println!("cargo:rerun-if-changed=mapio.manifest");
    let manifest = std::fs::read_to_string("mapio.manifest").expect("mapio.manifest");
    let win = tauri_build::WindowsAttributes::new().app_manifest(manifest);
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(win)).expect("failed to run tauri-build");
}

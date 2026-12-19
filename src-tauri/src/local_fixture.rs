//! Development-only isolation for native UI acceptance runs.
use std::path::PathBuf;

#[cfg(any(feature = "gui", unix))]
pub(crate) fn trace(stage: &str) {
    if !enabled() { return; }
    let Some(root) = std::env::var_os("MAPIO_FIXTURE_DATA_DIR").map(PathBuf::from) else { return; };
    if !root.is_absolute() || !root.is_dir() || crate::settings::is_reparse_point(&root) { return; }
    let path = root.join("native-startup.log");
    if crate::settings::is_reparse_point(&path) { return; }
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) else { return; };
    let millis = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let _ = std::io::Write::write_all(&mut file, format!("{millis} {stage}\n").as_bytes());
}

pub(crate) fn enabled() -> bool {
    cfg!(debug_assertions) && std::env::var_os("MAPIO_FIXTURE_MODE").as_deref() == Some(std::ffi::OsStr::new("1"))
}

#[cfg(any(feature = "gui", unix))]
pub(crate) fn app_data_dir(default: PathBuf) -> Result<PathBuf, String> {
    let override_dir = std::env::var_os("MAPIO_FIXTURE_DATA_DIR").map(PathBuf::from);
    resolve_app_data_dir(default, enabled(), override_dir)
}

#[cfg(any(feature = "gui", unix))]
pub(crate) fn assistant_data_dir() -> Result<Option<PathBuf>, String> {
    if !enabled() { return Ok(None); }
    let root = std::env::var_os("MAPIO_FIXTURE_DATA_DIR").map(PathBuf::from).ok_or("MAPIO_FIXTURE_DATA_DIR is required in fixture mode")?;
    if !root.is_absolute() || crate::settings::is_reparse_point(&root) {
        return Err("Fixture data directory must be absolute and cannot be a link".into());
    }
    std::fs::create_dir_all(&root).map_err(|e| format!("Cannot create fixture data directory: {e}"))?;
    if crate::settings::is_reparse_point(&root) { return Err("Fixture data directory is a link".into()); }
    let assistant = fixture_assistant_path(&root);
    if crate::settings::is_reparse_point(&assistant) { return Err("Fixture assistant directory is a link".into()); }
    std::fs::create_dir_all(&assistant).map_err(|e| format!("Cannot create fixture assistant directory: {e}"))?;
    if crate::settings::is_reparse_point(&assistant) { return Err("Fixture assistant directory is a link".into()); }
    Ok(Some(assistant))
}

#[cfg(any(feature = "gui", unix))]
pub(crate) fn target_path() -> Result<Option<PathBuf>, String> {
    if !enabled() { return Ok(None); }
    let root = std::env::var_os("MAPIO_FIXTURE_DATA_DIR").map(PathBuf::from).ok_or("MAPIO_FIXTURE_DATA_DIR is required in fixture mode")?;
    if !root.is_absolute() || crate::settings::is_reparse_point(&root) { return Err("Fixture data directory must be absolute and cannot be a link".into()); }
    std::fs::create_dir_all(&root).map_err(|e| format!("Cannot create fixture data directory: {e}"))?;
    if crate::settings::is_reparse_point(&root) { return Err("Fixture data directory is a link".into()); }
    let target = root.join("fixture-target");
    if crate::settings::is_reparse_point(&target) { return Err("Fixture target is a link".into()); }
    std::fs::create_dir_all(&target).map_err(|e| format!("Cannot create fixture target directory: {e}"))?;
    if crate::settings::is_reparse_point(&target) { return Err("Fixture target is a link".into()); }
    Ok(Some(target))
}

#[cfg(any(feature = "gui", unix))]
pub(crate) fn target_identity(target: &str) -> Option<String> {
    if !enabled() { return None; }
    let expected = target_path().ok()??.canonicalize().ok()?;
    let actual = PathBuf::from(target).canonicalize().ok()?;
    if actual != expected { return None; }
    Some(format!("fixture:{}", actual.to_string_lossy()))
}

#[cfg(any(feature = "gui", unix))]
pub(crate) fn synthetic_drive_row() -> Result<Option<(String, String, u64, u64)>, String> {
    let Some(target) = target_path()? else { return Ok(None); };
    let path = target.to_string_lossy().into_owned();
    Ok(Some((path, "Synthetic fixture target (no disk I/O)".into(), 1024 * 1024 * 1024, 1024 * 1024 * 1024)))
}

#[cfg(any(feature = "gui", unix))]
fn resolve_app_data_dir(default: PathBuf, fixture: bool, override_dir: Option<PathBuf>) -> Result<PathBuf, String> {
    if !fixture { return Ok(default); }
    let path = override_dir.ok_or("MAPIO_FIXTURE_DATA_DIR is required in fixture mode")?;
    if !path.is_absolute() || crate::settings::is_reparse_point(&path) {
        return Err("Fixture data directory must be absolute and cannot be a link".into());
    }
    Ok(path)
}

fn fixture_assistant_path(root: &std::path::Path) -> PathBuf { root.join("assistant") }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(feature = "gui", unix))]
    fn app_data_override_is_required_absolute_and_debug_only() {
        let default = PathBuf::from("default-data");
        assert_eq!(resolve_app_data_dir(default.clone(), false, None).unwrap(), default);
        assert!(resolve_app_data_dir(PathBuf::new(), true, None).is_err());
        assert!(resolve_app_data_dir(PathBuf::new(), true, Some(PathBuf::from("relative"))).is_err());
        let fixture = std::env::temp_dir().join("mapio-fixture-data");
        assert_eq!(resolve_app_data_dir(PathBuf::new(), true, Some(fixture.clone())).unwrap(), fixture);
    }

    #[test]
    #[cfg(any(feature = "gui", unix))]
    fn fixture_assistant_data_is_nested_under_the_isolated_app_data_root() {
        let fixture = PathBuf::from("C:/fixtures/mapio");
        assert_eq!(fixture.join("assistant"), fixture_assistant_path(&fixture));
    }
}

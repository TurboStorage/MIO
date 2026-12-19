//! Start MapIO at login in view-only display mode on Linux, through a per-user XDG autostart entry. Off by default.
//! The only file written is `autostart/mapio.desktop` under the config home. The entry carries a managed marker, so an
//! entry the user wrote by hand is never overwritten or removed.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

const MARKER: &str = "X-MapIO-Managed=true";

/// The XDG config home: `$XDG_CONFIG_HOME` when it is an absolute path, otherwise `$HOME/.config`.
pub fn config_home() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return Ok(dir);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute()).ok_or("HOME is not set")?;
    Ok(home.join(".config"))
}

pub fn autostart_file(config_home: &Path) -> PathBuf {
    config_home.join("autostart").join("mapio.desktop")
}

/// Exec values are quoted, and inside the quotes `"`, `` ` ``, `$` and `\` take a backslash. A desktop entry cannot
/// hold a line break, so such a path is refused.
pub fn quote_exec(path: &str) -> Result<String, String> {
    if path.contains('\n') || path.contains('\r') { return Err("The program path contains a line break.".into()); }
    let mut out = String::from("\"");
    for c in path.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') { out.push('\\'); }
        out.push(c);
    }
    out.push('"');
    Ok(out)
}

pub fn desktop_entry(exe: &str) -> Result<String, String> {
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=MapIO display mode\nComment=Start MapIO full screen in view-only rotation mode\nExec=env MAPIO_DISPLAY_MODE=1 {}\nTerminal=false\nCategories=Utility;\n{MARKER}\n",
        quote_exec(exe)?
    ))
}

/// On when the entry exists, starts the display mode, and is not hidden.
pub fn is_enabled(config_home: &Path) -> bool {
    std::fs::read_to_string(autostart_file(config_home)).map(|text| {
        text.contains("MAPIO_DISPLAY_MODE=1") && !text.lines().any(|l| l.trim() == "Hidden=true")
    }).unwrap_or(false)
}

/// Writes or removes the managed entry. A file without the managed marker is someone else's and is left alone.
pub fn set_enabled(config_home: &Path, exe: &str, enabled: bool) -> Result<(), String> {
    let file = autostart_file(config_home);
    match std::fs::read_to_string(&file) {
        Ok(existing) if !existing.contains(MARKER) => {
            return Err(format!("{} was not written by MapIO; it is left as it is.", file.display()));
        }
        Ok(_) | Err(_) => {}
    }
    if !enabled {
        return match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Cannot remove {}: {e}", file.display())),
        };
    }
    let entry = desktop_entry(exe)?;
    let dir = file.parent().ok_or("autostart path has no parent")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
    // write beside the target and rename, so a crash never leaves a half-written entry
    let tmp = dir.join("mapio.desktop.tmp");
    std::fs::write(&tmp, entry).map_err(|e| format!("Cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &file).map_err(|e| format!("Cannot place {}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(tag: &str) -> PathBuf {
        let dir = crate::bench::test_root().join(format!("mapio-autostart-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn enable_writes_the_display_entry_and_disable_removes_it() {
        let cfg = home("toggle");
        assert!(!is_enabled(&cfg));
        set_enabled(&cfg, "/usr/bin/mapio", true).unwrap();
        assert!(is_enabled(&cfg));
        let text = std::fs::read_to_string(autostart_file(&cfg)).unwrap();
        assert!(text.contains("Exec=env MAPIO_DISPLAY_MODE=1 \"/usr/bin/mapio\"\n"), "{text}");
        assert!(!text.contains("Hidden="), "a Hidden line would make the desktop ignore it");
        set_enabled(&cfg, "/usr/bin/mapio", true).unwrap();
        assert!(is_enabled(&cfg), "enabling twice keeps one entry");
        set_enabled(&cfg, "/usr/bin/mapio", false).unwrap();
        assert!(!is_enabled(&cfg));
        set_enabled(&cfg, "/usr/bin/mapio", false).unwrap();
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn a_hand_written_entry_is_never_overwritten_or_removed() {
        let cfg = home("user");
        std::fs::create_dir_all(cfg.join("autostart")).unwrap();
        std::fs::write(autostart_file(&cfg), "[Desktop Entry]\nExec=mine\n").unwrap();
        assert!(set_enabled(&cfg, "/usr/bin/mapio", true).is_err());
        assert!(set_enabled(&cfg, "/usr/bin/mapio", false).is_err());
        assert_eq!(std::fs::read_to_string(autostart_file(&cfg)).unwrap(), "[Desktop Entry]\nExec=mine\n");
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn exec_quoting_escapes_reserved_characters_and_refuses_line_breaks() {
        assert_eq!(quote_exec("/opt/My Apps/mapio").unwrap(), "\"/opt/My Apps/mapio\"");
        assert_eq!(quote_exec("/a$b`c\"d\\e").unwrap(), "\"/a\\$b\\`c\\\"d\\\\e\"");
        assert!(quote_exec("/bad\npath").is_err());
        let cfg = home("newline");
        assert!(set_enabled(&cfg, "/bad\nExec=evil", true).is_err());
        assert!(!autostart_file(&cfg).exists(), "nothing is written for a refused path");
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn a_hidden_entry_reads_as_off() {
        let cfg = home("hidden");
        std::fs::create_dir_all(cfg.join("autostart")).unwrap();
        let text = format!("{}Hidden=true\n", desktop_entry("/usr/bin/mapio").unwrap());
        std::fs::write(autostart_file(&cfg), text).unwrap();
        assert!(!is_enabled(&cfg));
        let _ = std::fs::remove_dir_all(cfg);
    }
}

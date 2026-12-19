//! Linux desktop operations that do not require elevated privileges.

fn validate_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/') || path.contains('\0') { return Err("An absolute local path is required".into()); }
    Ok(())
}

pub fn open_path(path: &str) -> Result<(), String> {
    validate_path(path)?;
    let mut child = std::process::Command::new("xdg-open").arg(path).spawn().map_err(|e| format!("Cannot open {path}: {e}"))?;
    std::thread::spawn(move || { let _ = child.wait(); });
    Ok(())
}

fn reveal_target(path: &str) -> Result<std::path::PathBuf, String> {
    validate_path(path)?;
    let path = std::path::Path::new(path);
    if !path.exists() {
        return Err(format!("Cannot reveal missing path {}", path.display()));
    }
    if path.is_dir() {
        Ok(path.to_path_buf())
    } else {
        path.parent()
            .filter(|parent| parent.is_dir())
            .map(std::path::Path::to_path_buf)
            .ok_or_else(|| format!("Cannot reveal {}: its parent folder is unavailable", path.display()))
    }
}

/// Encodes an absolute NUL-free path as a `file://` URI for `org.freedesktop.FileManager1`.
pub fn file_uri(path: &str) -> Result<String, String> {
    validate_path(path)?;
    let mut out = String::from("file://");
    for &b in path.as_bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    Ok(out)
}

fn call_file_manager1(method: &str, uri: &str) -> Result<(), String> {
    let arg = format!("['{uri}']");
    let status = std::process::Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.FileManager1",
            "--object-path",
            "/org/freedesktop/FileManager1",
            "--method",
            method,
            &arg,
            "",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("Cannot invoke gdbus for {method}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("org.freedesktop.FileManager1.{method} exited with {status}"))
    }
}

/// Reveals the path in the user's file manager (preferring `org.freedesktop.FileManager1.ShowItems`, falling back to `xdg-open`).
pub fn reveal_path(path: &str) -> Result<(), String> {
    let folder = reveal_target(path)?;
    if let Ok(uri) = file_uri(path) {
        if call_file_manager1("org.freedesktop.FileManager1.ShowItems", &uri).is_ok() {
            return Ok(());
        }
    }
    open_path(&folder.to_string_lossy())
}

/// Opens the native file properties dialog via `org.freedesktop.FileManager1.ShowItemProperties`.
pub fn show_properties(path: &str) -> Result<(), String> {
    validate_path(path)?;
    if !std::path::Path::new(path).exists() {
        return Err(format!("Cannot show properties for missing path {path}"));
    }
    let uri = file_uri(path)?;
    call_file_manager1("org.freedesktop.FileManager1.ShowItemProperties", &uri)
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

fn sanitize_icon_stem(raw: &str) -> Option<String> {
    let stem = raw.trim();
    let stem = stem.strip_suffix(".exe").or_else(|| stem.strip_suffix(".EXE")).unwrap_or(stem);
    if stem.is_empty() || stem.contains('/') || stem.contains('\\') || stem.contains("..") || stem.contains('\0') {
        return None;
    }
    if stem.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
        Some(stem.to_string())
    } else {
        None
    }
}

fn icon_candidates(name: &str, exe: Option<&str>) -> Vec<String> {
    let mut stems = Vec::new();
    let mut push = |raw: &str| {
        if let Some(s) = sanitize_icon_stem(raw) {
            let lower = s.to_ascii_lowercase();
            if !stems.contains(&s) { stems.push(s); }
            if !stems.contains(&lower) { stems.push(lower); }
        }
    };
    if let Some(path) = exe {
        if let Some(base) = std::path::Path::new(path).file_name().and_then(|s| s.to_str()) {
            push(base);
        }
    }
    push(name);
    stems
}

const MAX_ICON_BYTES: u64 = 256 * 1024;

pub(crate) fn resolve_icon_in_roots(roots: &[&std::path::Path], name: &str, exe: Option<&str>) -> Option<String> {
    let stems = icon_candidates(name, exe);
    if stems.is_empty() { return None; }
    let subdirs = ["48x48/apps", "32x32/apps", "64x64/apps", "128x128/apps", ""];
    for root in roots {
        for stem in &stems {
            for sub in subdirs {
                let candidate = if sub.is_empty() {
                    root.join(format!("{stem}.png"))
                } else {
                    root.join(sub).join(format!("{stem}.png"))
                };
                let Ok(meta) = std::fs::symlink_metadata(&candidate) else { continue };
                if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > MAX_ICON_BYTES { continue; }
                let Ok(bytes) = std::fs::read(&candidate) else { continue };
                if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                    return Some(format!("data:image/png;base64,{}", encode_base64(&bytes)));
                }
            }
        }
    }
    None
}

/// Resolves a process icon from standard XDG icon/pixmap directories as a PNG data URI.
pub fn proc_icon(name: &str, exe: Option<&str>) -> Option<String> {
    let roots = [
        std::path::Path::new("/usr/share/icons/hicolor"),
        std::path::Path::new("/usr/share/pixmaps"),
    ];
    resolve_icon_in_roots(&roots, name, exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_requires_an_absolute_nul_free_path() {
        assert!(validate_path("/home/user/file").is_ok());
        assert!(validate_path("/file with spaces").is_ok());
        assert!(validate_path("relative").is_err());
        assert!(validate_path("--help").is_err());
        assert!(validate_path("/bad\0path").is_err());
    }

    #[test]
    fn reveal_uses_the_path_itself_for_directories_and_parent_for_files() {
        let root = std::env::temp_dir().join(format!("mapio-reveal-{}", std::process::id()));
        let folder = root.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("result.json");
        std::fs::write(&file, b"{}").unwrap();

        assert_eq!(reveal_target(&folder.to_string_lossy()).unwrap(), folder);
        assert_eq!(reveal_target(&file.to_string_lossy()).unwrap(), folder);
        assert!(reveal_target(&root.join("missing").to_string_lossy()).is_err());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn file_uri_encodes_spaces_and_rejects_relative_or_nul_paths() {
        assert_eq!(file_uri("/home/user/my file.txt").unwrap(), "file:///home/user/my%20file.txt");
        assert!(file_uri("relative/path").is_err());
        assert!(file_uri("/bad\0path").is_err());
        assert!(show_properties("/definitely/missing/mapio-test-path").is_err());
    }

    #[test]
    fn proc_icon_resolves_valid_png_and_rejects_traversal() {
        let root = std::env::temp_dir().join(format!("mapio-icons-{}", std::process::id()));
        let apps = root.join("48x48/apps");
        std::fs::create_dir_all(&apps).unwrap();
        let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        std::fs::write(apps.join("firefox.png"), png_bytes).unwrap();
        std::fs::write(apps.join("notapng.png"), b"not-a-png").unwrap();

        let got = resolve_icon_in_roots(&[&root], "Firefox", Some("/usr/bin/firefox")).unwrap();
        assert!(got.starts_with("data:image/png;base64,"));
        assert!(resolve_icon_in_roots(&[&root], "../etc/passwd", None).is_none());
        assert!(resolve_icon_in_roots(&[&root], "notapng", None).is_none());

        std::fs::remove_dir_all(root).unwrap();
    }
}

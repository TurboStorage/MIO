//! The one save path for exports (CSV, JSON, PNG, SVG, HTML, Markdown). The native Save dialog is opened here, not in the
//! webview, and the file is written only to the path that dialog returned. The frontend never names an absolute path.
//! Request: raw bytes as the body; the name, MIME type and last-used folder arrive as headers.

use std::path::{Component, Path, PathBuf};

use tauri::ipc::{InvokeBody, Request};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

/// Folder under the user's Documents folder that exports default to.
pub const EXPORT_FOLDER_NAME: &str = "MapIO exports";
/// Longest file name component, in UTF-8 bytes: 255 is the real limit on ext4 (bytes) and NTFS (UTF-16 units; a UTF-8
/// byte count is never smaller than the UTF-16 unit count, so one byte count satisfies both).
const MAX_NAME_BYTES: usize = 255;

const RESERVED_WINDOWS_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3",
    "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Extension (without the dot) for a MIME type the exports use. Unknown types are refused.
pub fn extension_for_mime(mime: &str) -> Option<&'static str> {
    let base = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    Some(match base.as_str() {
        "text/csv" => "csv",
        "application/json" => "json",
        "image/png" => "png",
        "image/svg+xml" => "svg",
        "text/html" => "html",
        "text/markdown" => "md",
        "text/plain" => "txt",
        _ => return None,
    })
}

/// Makes a file name safe on Windows and Linux: control characters and path or shell characters become "-", reserved
/// device names get a "_" suffix, trailing dots and spaces are dropped, and the name is capped at 255 bytes (the file-name
/// component limit, `MAX_NAME_BYTES`) while keeping its extension. An empty result becomes "export".
pub fn sanitize_file_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c })
        .collect();
    let (stem, ext) = match cleaned.rfind('.') {
        Some(i) if i > 0 && cleaned.len() - i <= 12 && !cleaned[i + 1..].contains(' ') => (&cleaned[..i], &cleaned[i..]),
        _ => (cleaned.as_str(), ""),
    };
    let mut stem = stem.trim_end_matches(['.', ' ']).to_string();
    if RESERVED_WINDOWS_NAMES.iter().any(|r| r.eq_ignore_ascii_case(stem.trim())) {
        stem.push('_');
    }
    let mut out = format!("{stem}{ext}");
    if out.len() > MAX_NAME_BYTES {
        // `ext` is at most 12 bytes (see above), so the stem always has room left.
        out = format!("{}{}", take_bytes(&stem, MAX_NAME_BYTES - ext.len()), ext);
    }
    let trimmed = out.trim_matches(['.', ' ']).to_string();
    if trimmed.is_empty() {
        "export".to_string()
    } else {
        trimmed
    }
}

/// The longest prefix of `s` that is at most `max` bytes and ends on a character boundary.
fn take_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Checks the path the Save dialog returned before anything is written to it: absolute, no parent-directory parts,
/// the requested extension, not an existing folder, and an existing parent folder. Returns the same path on success.
pub fn validate_export_target(path: &Path, expected_ext: &str) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err("The export path is not absolute.".into());
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("The export path contains a parent-folder part.".into());
    }
    let file_name = path.file_name().and_then(|n| n.to_str()).ok_or("The export path has no file name.")?;
    if file_name.is_empty() || file_name.ends_with('.') || file_name.ends_with(' ') {
        return Err("The export file name is not valid.".into());
    }
    let ext_ok = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(expected_ext));
    if !ext_ok {
        return Err(format!("The export must end in .{expected_ext}."));
    }
    if path.is_dir() {
        return Err("The export path is a folder.".into());
    }
    match path.parent() {
        Some(parent) if parent.is_dir() => Ok(path.to_path_buf()),
        _ => Err("The export folder does not exist.".into()),
    }
}

/// Decodes %XX escapes (the webview sends names and folders percent-encoded so any character fits a header).
pub fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn header_text(request: &Request<'_>, name: &str) -> Option<String> {
    let raw = request.headers().get(name).and_then(|v| v.to_str().ok())?;
    percent_decode(raw).filter(|s| !s.is_empty())
}

/// The body's bytes. Only raw bytes are accepted and there is no size ceiling: the save refuses only when the target
/// volume has no room for them (`save_export`).
fn raw_body(body: &InvokeBody) -> Result<&[u8], String> {
    match body {
        InvokeBody::Raw(bytes) => Ok(bytes),
        InvokeBody::Json(_) => Err("The export must be sent as raw bytes.".into()),
    }
}

/// Refuses a write the target volume cannot hold. Only a volume that reports fewer free bytes than the write needs is
/// refused; a volume whose free space cannot be read is left to the write itself to report.
pub(crate) fn check_room(target: &Path, needed: u64) -> Result<(), String> {
    match crate::history::space_at(target) {
        Some((_, free)) if free < needed => Err(format!("The export needs {needed} bytes; the volume holds {free} bytes free.")),
        _ => Ok(()),
    }
}

/// The folder the webview remembered, when it is safe to open: an absolute path on a local drive. UNC (`\\server\share`),
/// `\\?\` and `\\.\` forms are refused before any filesystem call, since `is_dir` on a UNC path opens an SMB connection.
fn usable_folder_hint(hint: &str) -> Option<PathBuf> {
    if hint.starts_with("\\\\") || hint.starts_with("//") {
        return None;
    }
    let p = PathBuf::from(hint);
    (p.is_absolute() && !p.components().any(|c| is_network_or_device_prefix(&c)) && p.is_dir()).then_some(p)
}

/// A `\\server\share`, `\\?\` or `\\.\` prefix component (only Windows paths have prefixes; elsewhere this is false).
fn is_network_or_device_prefix(c: &Component<'_>) -> bool {
    use std::path::Prefix;
    match c {
        Component::Prefix(p) => !matches!(p.kind(), Prefix::Disk(_)),
        _ => false,
    }
}

/// Opens the Save dialog and writes the bytes to the path it returns. Resolves to the saved path, or null when the user
/// cancels.
#[tauri::command]
pub async fn save_export(app: AppHandle, request: Request<'_>) -> Result<Option<String>, String> {
    // The body is copied once here so the write can run off this thread; the target volume's room is checked after the dialog.
    let bytes = raw_body(request.body())?.to_vec();
    let mime = header_text(&request, "x-export-mime").ok_or("The export has no MIME type.")?;
    let ext = extension_for_mime(&mime).ok_or("This export type is not allowed.")?;
    let name = header_text(&request, "x-export-name").unwrap_or_else(|| format!("export.{ext}"));
    let folder_hint = header_text(&request, "x-export-folder");
    let Some(target) = ask_save_path(&app, &name, ext, folder_hint.as_deref()).await? else {
        return Ok(None);
    };
    check_room(&target, bytes.len() as u64)?;
    // A blocking file write does not run on the async runtime's thread.
    let shown = target.display().to_string();
    tauri::async_runtime::spawn_blocking(move || crate::history_io::save_atomic_bytes(&target, &bytes))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(Some(shown))
}

/// Opens the Save dialog for a file `name` (sanitized here) of type `ext`, starting in the remembered folder when it is a
/// usable local folder, else Documents\MapIO exports. Returns the checked path, or None when the user cancels.
pub async fn ask_save_path(app: &AppHandle, name: &str, ext: &'static str, folder_hint: Option<&str>) -> Result<Option<PathBuf>, String> {
    let name = sanitize_file_name(name);
    let default_dir = match folder_hint.and_then(usable_folder_hint) {
        Some(p) => p,
        // A Linux account can have no Documents folder set; its home folder is used then.
        None => app
            .path()
            .document_dir()
            .or_else(|_| app.path().home_dir())
            .map_err(|e| e.to_string())?
            .join(EXPORT_FOLDER_NAME),
    };
    std::fs::create_dir_all(&default_dir).map_err(|e| e.to_string())?;

    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog()
        .file()
        .set_title("Save export")
        .set_file_name(&name)
        .set_directory(&default_dir)
        .add_filter(ext.to_uppercase(), &[ext])
        .save_file(move |chosen| {
            let _ = tx.send(chosen);
        });
    let chosen = tauri::async_runtime::spawn_blocking(move || rx.recv())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|_| "The Save dialog closed without a result.".to_string())?;
    let Some(file_path) = chosen else {
        return Ok(None);
    };
    let path = file_path.into_path().map_err(|e| e.to_string())?;
    validate_export_target(&path, ext).map(Some)
}

/// A run's series CSV, streamed from each pass's series file to the path the Save dialog returns (`bench::series_csv`):
/// any run length exports whole, and the webview never holds the rows. Resolves to the saved path, or null on cancel.
pub async fn save_series(app: &AppHandle, bench_path: &Path, run_id: u64, name: &str, folder: Option<&str>) -> Result<Option<String>, String> {
    let dir = bench_path.parent().unwrap_or(Path::new("."));
    let run = crate::bench_store::RunStore::new(dir).get(run_id)?.ok_or("That run is not in history.")?;
    let run: crate::bench::BenchRun = serde_json::from_value(run).map_err(|e| format!("The run record could not be read: {e}"))?;
    let series_dir = crate::bench_store::telemetry_dir(bench_path);
    let Some(target) = ask_save_path(app, name, "csv", folder).await? else {
        return Ok(None);
    };
    let shown = target.display().to_string();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        crate::history_io::save_atomic_with(&target, |f| {
            let mut out = std::io::BufWriter::with_capacity(1 << 20, f);
            crate::bench::series_csv::write_csv(&run, series_dir.as_deref(), &mut out).map(|_| ())
        })
        .map_err(|e| format!("writing {} failed: {e}", target.display()))
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(Some(shown))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_maps_to_extension_and_unknown_is_refused() {
        assert_eq!(extension_for_mime("text/csv;charset=utf-8"), Some("csv"));
        assert_eq!(extension_for_mime("image/svg+xml"), Some("svg"));
        assert_eq!(extension_for_mime("application/x-msdownload"), None);
        assert_eq!(extension_for_mime("text/html"), Some("html"));
    }

    #[test]
    fn percent_decode_reads_escapes_and_rejects_broken_ones() {
        assert_eq!(percent_decode("MapIO%20exports").as_deref(), Some("MapIO exports"));
        assert_eq!(percent_decode("C%3A%5Cdata").as_deref(), Some("C:\\data"));
        assert_eq!(percent_decode("plain.csv").as_deref(), Some("plain.csv"));
        assert!(percent_decode("bad%2").is_none());
        assert!(percent_decode("bad%zz").is_none());
    }

    #[test]
    fn sanitize_strips_path_and_control_characters() {
        assert_eq!(sanitize_file_name("a/b\\c:d*e?.csv"), "a-b-c-d-e-.csv");
        assert_eq!(sanitize_file_name("tab\there.json"), "tab-here.json");
    }

    #[test]
    fn sanitize_handles_reserved_names_dots_and_empty() {
        assert_eq!(sanitize_file_name("CON.csv"), "CON_.csv");
        assert_eq!(sanitize_file_name("nul"), "nul_");
        assert_eq!(sanitize_file_name("report. ."), "report");
        assert_eq!(sanitize_file_name("..."), "export");
        assert_eq!(sanitize_file_name(""), "export");
    }

    #[test]
    fn sanitize_caps_length_and_keeps_extension() {
        let long = format!("{}.png", "x".repeat(300));
        let out = sanitize_file_name(&long);
        assert_eq!(out.len(), MAX_NAME_BYTES, "the stem fills the 255-byte component limit");
        assert!(out.ends_with(".png"));
        // Multi-byte stems are cut on a character boundary and still fit the byte limit.
        let wide = format!("{}.csv", "é".repeat(200));
        let out = sanitize_file_name(&wide);
        assert!(out.len() <= MAX_NAME_BYTES && out.ends_with(".csv"));
    }

    #[test]
    fn a_name_under_the_component_limit_is_kept_whole() {
        let name = format!("{}.csv", "x".repeat(200));
        assert_eq!(sanitize_file_name(&name), name, "a 204-char name is no longer cut to 120");
    }

    #[test]
    fn the_body_has_no_size_ceiling_and_json_is_refused() {
        let big = InvokeBody::Raw(vec![0u8; 1 << 20]);
        assert_eq!(raw_body(&big).unwrap().len(), 1 << 20);
        assert!(raw_body(&InvokeBody::Json(serde_json::Value::Null)).unwrap_err().contains("raw bytes"));
    }

    #[test]
    fn a_write_is_refused_only_when_the_volume_lacks_the_room() {
        let dir = std::env::temp_dir().join(format!("mapio-export-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("room.csv");
        assert!(check_room(&target, 1).is_ok());
        assert!(check_room(&target, u64::MAX).unwrap_err().contains("needs"), "more than any volume holds is refused");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_folder_hint_refuses_unc_and_device_forms_before_any_filesystem_call() {
        for bad in [r"\\server\share\exports", r"\\?\C:\exports", r"\\?\UNC\server\share", r"\\.\PhysicalDrive1", "//server/share/exports"] {
            assert!(usable_folder_hint(bad).is_none(), "{bad}");
        }
        let dir = std::env::temp_dir();
        assert_eq!(usable_folder_hint(&dir.to_string_lossy()), Some(dir), "a local existing folder is used");
        assert!(usable_folder_hint("relative/folder").is_none());
        assert!(usable_folder_hint("").is_none());
    }

    #[test]
    fn target_must_be_absolute_with_matching_extension_in_existing_folder() {
        let dir = std::env::temp_dir().join(format!("mapio-export-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("run.csv");
        assert_eq!(validate_export_target(&good, "csv").unwrap(), good);
        assert!(validate_export_target(Path::new("relative/run.csv"), "csv").is_err());
        assert!(validate_export_target(&dir.join("run.exe"), "csv").is_err());
        assert!(validate_export_target(&dir.join("..").join("run.csv"), "csv").is_err());
        assert!(validate_export_target(&dir, "csv").is_err());
        assert!(validate_export_target(&dir.join("missing").join("run.csv"), "csv").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}

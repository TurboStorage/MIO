//! Trace folder confinement. A replay trace and a recording are named by a plain relative name
//! inside MapIO's trace folder; the host (GUI or CLI) sets that folder, a profile or config never can.
//!
//! `trace_name_problem` is a string-level check with the same rules on both OSes (the editor mirrors it in
//! `src/benchProfile.ts` `traceNameProblem`; both read `scripts/checks/trace-path-cases.json`). A refused name never
//! reaches the file system: no `exists`, `canonicalize` or `open` runs on it, so a UNC name or a device name is never
//! looked up. An accepted name is joined to the trace folder and canonicalized, and the result (for a new file, its
//! parent folder) must still be inside the canonical trace folder, which also stops a link or junction that leads out.

use std::path::{Path, PathBuf};

/// The longest trace name accepted, in bytes (every accepted character is one byte).
pub const MAX_TRACE_NAME: usize = 200;

/// The first problem with a trace name, as a stable code (shared with the frontend tests), or None when it is accepted.
pub fn trace_name_code(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("empty");
    }
    if name.len() > MAX_TRACE_NAME {
        return Some("too_long");
    }
    if name.starts_with(['/', '\\']) {
        return Some("leading_separator");
    }
    if name.contains(':') {
        return Some("colon");
    }
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b'\\')) {
        return Some("bad_char");
    }
    for seg in name.split(['/', '\\']) {
        if seg.is_empty() {
            return Some("empty_segment");
        }
        if seg == "." || seg == ".." {
            return Some("dot_segment");
        }
        if seg.ends_with('.') {
            return Some("trailing_dot");
        }
        if seg.starts_with('-') {
            return Some("leading_dash");
        }
        if is_reserved(seg) {
            return Some("reserved");
        }
    }
    None
}

/// A Windows device name, alone or with any extension (`CON`, `nul.txt`, `COM1.a.b`), compared without case.
fn is_reserved(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or("").to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        s if s.len() == 4 && (s.starts_with("COM") || s.starts_with("LPT")) => s.as_bytes()[3].is_ascii_digit(),
        _ => false,
    }
}

/// Splits an accepted name into its parts (either slash separates folders on both OSes).
fn parts(name: &str) -> impl Iterator<Item = &str> {
    name.split(['/', '\\'])
}

/// The canonical trace folder, or why there is none. `None` (a host that set no folder) refuses every trace.
fn canonical_dir(dir: Option<&Path>) -> Result<PathBuf, String> {
    let dir = dir.ok_or_else(|| "no trace folder is set for this run, so no trace file can be read or written".to_string())?;
    std::fs::canonicalize(dir).map_err(|e| format!("the trace folder \"{}\" cannot be used: {e}", dir.display()))
}

/// Resolves the name of a trace that must already exist (a replay trace) to its canonical path inside the trace folder.
pub fn resolve_existing(dir: Option<&Path>, name: &str) -> Result<PathBuf, String> {
    if let Some(p) = trace_name_problem(name) {
        return Err(format!("trace \"{}\": {p}", name.escape_debug()));
    }
    let root = canonical_dir(dir)?;
    let mut joined = root.clone();
    joined.extend(parts(name));
    let real = std::fs::canonicalize(&joined).map_err(|e| format!("trace \"{name}\" in the trace folder cannot be read: {e}"))?;
    if !real.starts_with(&root) || real == root {
        return Err(format!("trace \"{name}\" leads outside the trace folder (a link or junction); it is refused"));
    }
    Ok(real)
}

/// Resolves the name of a trace to be created (a recording): its folder must exist inside the trace folder (it is never
/// created here) and nothing may exist under the name yet, a dangling link included.
pub fn resolve_new(dir: Option<&Path>, name: &str) -> Result<PathBuf, String> {
    if let Some(p) = trace_name_problem(name) {
        return Err(format!("trace \"{}\": {p}", name.escape_debug()));
    }
    let root = canonical_dir(dir)?;
    let segs: Vec<&str> = parts(name).collect();
    let (file, folders) = segs.split_last().expect("an accepted name has a part");
    let mut parent = root.clone();
    parent.extend(folders.iter().copied());
    let parent = std::fs::canonicalize(&parent).map_err(|e| format!("the folder of trace \"{name}\" does not exist in the trace folder: {e}"))?;
    if !parent.starts_with(&root) {
        return Err(format!("the folder of trace \"{name}\" leads outside the trace folder (a link or junction); it is refused"));
    }
    let full = parent.join(file);
    if std::fs::symlink_metadata(&full).is_ok() {
        return Err(format!("trace \"{name}\" already exists; choose a new name (a recording is never overwritten)"));
    }
    Ok(full)
}

/// The trace folder a host uses: `traces` next to its data file, created when missing. Creating it may fail (a CLI
/// default folder that needs root, for example); that only matters to a run that names a trace, which is then refused
/// by the resolver, so the failure is not fatal here.
pub fn host_trace_dir(data_dir: &Path) -> PathBuf {
    let d = data_dir.join("traces");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// The GUI's trace folder: `traces` in the folder of its benchmark history file (`bench.json`).
pub fn gui_trace_dir(bench_path: &Path) -> Option<PathBuf> {
    bench_path.parent().map(host_trace_dir)
}

/// The first problem with a trace name, as a message, or None when it is accepted.
pub fn trace_name_problem(name: &str) -> Option<String> {
    trace_name_code(name).map(|c| message(c).to_string())
}

fn message(code: &str) -> &'static str {
    match code {
        "empty" => "the trace name is empty",
        "too_long" => "the trace name is longer than 200 characters",
        "leading_separator" => "the trace name starts with a slash; give a name inside the trace folder, not a full path",
        "colon" => "the trace name has a colon; give a name inside the trace folder, not a drive or a full path",
        "bad_char" => "the trace name may only use letters A-Z, digits, '.', '_', '-' and '/' or '\\' between folder names",
        "empty_segment" => "the trace name has an empty folder name (two slashes in a row, or a slash at the end)",
        "dot_segment" => "the trace name may not use '.' or '..' as a folder name",
        "trailing_dot" => "a name in the trace path ends with '.', which Windows drops",
        "leading_dash" => "a name in the trace path starts with '-'",
        "reserved" => "the trace name uses a reserved device name (CON, PRN, AUX, NUL, COM0-9, LPT0-9)",
        _ => "the trace name is not accepted",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CASES: &str = include_str!("../../../scripts/checks/trace-path-cases.json");

    #[test]
    fn every_shared_trace_name_case_gets_its_code() {
        let v: serde_json::Value = serde_json::from_str(CASES).unwrap();
        let cases = v["cases"].as_array().unwrap();
        assert!(cases.len() > 40);
        for c in cases {
            let name = c["name"].as_str().unwrap();
            let want = c["code"].as_str();
            assert_eq!(trace_name_code(name), want, "name {name:?}");
            assert_eq!(trace_name_problem(name).is_some(), want.is_some(), "name {name:?}");
        }
    }

    fn scratch(tag: &str) -> Option<PathBuf> {
        crate::bench::scratch_dir(tag)
    }

    #[test]
    fn a_refused_name_never_reaches_the_file_system() {
        // The folder does not exist: a name that reached the file system would get the folder error. A refused name
        // gets its own error first, so UNC and device names are never looked up.
        let missing = Path::new("/nonexistent-mapio-trace-folder");
        for bad in ["\\\\server\\share\\t.iolog", "//server/share/t.iolog", "C:\\Windows\\win.ini", "NUL", "../t.iolog", "/etc/passwd"] {
            let e = resolve_existing(Some(missing), bad).unwrap_err();
            assert!(!e.contains("trace folder \""), "{bad}: {e}");
            let e = resolve_new(Some(missing), bad).unwrap_err();
            assert!(!e.contains("trace folder \""), "{bad}: {e}");
        }
        assert!(resolve_existing(Some(missing), "t.iolog").unwrap_err().contains("cannot be used"));
        assert!(resolve_new(Some(missing), "t.iolog").unwrap_err().contains("cannot be used"));
    }

    #[test]
    fn no_trace_folder_refuses_every_name() {
        assert!(resolve_existing(None, "t.iolog").unwrap_err().contains("no trace folder"));
        assert!(resolve_new(None, "t.iolog").unwrap_err().contains("no trace folder"));
    }

    #[test]
    fn names_resolve_inside_the_trace_folder_and_a_recording_is_never_an_existing_file() {
        let Some(dir) = scratch("trace-path-resolve") else { return };
        let tdir = dir.join("traces");
        std::fs::create_dir_all(tdir.join("sub")).unwrap();
        std::fs::write(tdir.join("t.iolog"), "x").unwrap();
        std::fs::write(tdir.join("sub").join("s.iolog"), "x").unwrap();
        let root = std::fs::canonicalize(&tdir).unwrap();
        assert_eq!(resolve_existing(Some(&tdir), "t.iolog").unwrap(), root.join("t.iolog"));
        assert_eq!(resolve_existing(Some(&tdir), "sub/s.iolog").unwrap(), root.join("sub").join("s.iolog"));
        assert_eq!(resolve_existing(Some(&tdir), "sub\\s.iolog").unwrap(), root.join("sub").join("s.iolog"));
        assert!(resolve_existing(Some(&tdir), "missing.iolog").is_err());
        assert_eq!(resolve_new(Some(&tdir), "new.iolog").unwrap(), root.join("new.iolog"));
        assert_eq!(resolve_new(Some(&tdir), "sub/new.iolog").unwrap(), root.join("sub").join("new.iolog"));
        assert!(resolve_new(Some(&tdir), "t.iolog").unwrap_err().contains("already exists"));
        // The folder of a new recording is never created.
        assert!(resolve_new(Some(&tdir), "nofolder/new.iolog").unwrap_err().contains("does not exist"));
        assert!(!tdir.join("nofolder").exists());
        // The folder itself is not a trace.
        assert!(resolve_existing(Some(&tdir), "sub").is_ok(), "a folder resolves; reading it is refused by the reader");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A link or junction inside the trace folder that leads out is refused, for reading and for a new recording.
    #[test]
    fn a_link_out_of_the_trace_folder_is_refused() {
        let Some(dir) = scratch("trace-path-link") else { return };
        let tdir = dir.join("traces");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&tdir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("o.iolog"), "x").unwrap();
        let link = tdir.join("out");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
        #[cfg(windows)]
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&outside).output().map(|o| o.status.success()).unwrap_or(false);
        assert!(made, "could not make the link {} (junction or symlink)", link.display());
        let e = resolve_existing(Some(&tdir), "out/o.iolog").unwrap_err();
        assert!(e.contains("outside the trace folder"), "{e}");
        let e = resolve_new(Some(&tdir), "out/new.iolog").unwrap_err();
        assert!(e.contains("outside the trace folder"), "{e}");
        assert!(!outside.join("new.iolog").exists());
        #[cfg(windows)]
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A dangling link counts as existing: a recording is never created through it.
    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_an_existing_name() {
        let Some(dir) = scratch("trace-path-dangling") else { return };
        let tdir = dir.join("traces");
        std::fs::create_dir_all(&tdir).unwrap();
        std::os::unix::fs::symlink(dir.join("nowhere.iolog"), tdir.join("d.iolog")).unwrap();
        assert!(resolve_new(Some(&tdir), "d.iolog").unwrap_err().contains("already exists"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_host_trace_folder_is_traces_beside_the_data_file_and_is_created() {
        let Some(dir) = scratch("trace-path-host") else { return };
        let d = host_trace_dir(&dir);
        assert_eq!(d, dir.join("traces"));
        assert!(d.is_dir());
        assert_eq!(gui_trace_dir(&dir.join("bench.json")), Some(dir.join("traces")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

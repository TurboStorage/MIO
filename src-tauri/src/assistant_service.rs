//! Shared assistant storage commands. All disk work runs on the blocking pool.
use crate::assistant_store::{AssistantSettings, Journal, Record, Store};
use std::{path::{Path, PathBuf}, sync::{Arc, Mutex}};
use tauri::State;

#[derive(Clone, serde::Serialize)]
struct FixtureStreamEvent { conversation_id: String, request_id: String, sequence: u64, kind: String, text: String }

fn fixture_start_intent(question: &str) -> bool {
    let q = question.to_ascii_lowercase();
    ["start", "run", "begin", "benchmark it", "benchmark this"].iter().any(|needle| q.contains(needle))
}

fn validate_fixture_request(question: &str, snapshot: &crate::assistant_proposals::ProposalState, fixture_target: Option<&str>) -> Result<(), String> {
    if snapshot.raw || snapshot.job_id.is_some() {
        return Err("Fixture assistant requires an idle file-target benchmark".into());
    }
    if snapshot.target.as_deref().is_some_and(|selected| Some(selected) != fixture_target) {
        return Err("Fixture assistant only accepts its isolated synthetic target".into());
    }
    if fixture_start_intent(question) && (fixture_target.is_none() || snapshot.target.as_deref() != fixture_target) {
        return Err("Select the synthetic fixture target before requesting a start".into());
    }
    Ok(())
}

#[cfg(test)]
mod fixture_request_tests {
    use super::validate_fixture_request;
    use crate::assistant_proposals::ProposalState;

    fn snapshot(target: Option<&str>, raw: bool, job_id: Option<&str>) -> ProposalState {
        ProposalState { profile_revision: 0, target_revision: 0, target: target.map(str::to_owned), raw, job_id: job_id.map(str::to_owned), result_ids: vec![] }
    }

    #[test]
    fn fixture_guidance_does_not_require_a_benchmark_target() {
        assert!(validate_fixture_request("Explain queue depth", &snapshot(None, false, None), None).is_ok());
        assert!(validate_fixture_request("Explain queue depth", &snapshot(None, false, None), Some("fixture-target")).is_ok());
    }

    #[test]
    fn fixture_start_requires_its_selected_synthetic_target() {
        assert!(validate_fixture_request("Run a safe fixture benchmark", &snapshot(None, false, None), Some("fixture-target")).is_err());
        assert!(validate_fixture_request("Run a safe fixture benchmark", &snapshot(Some("fixture-target"), false, None), Some("fixture-target")).is_ok());
        assert!(validate_fixture_request("Run a safe fixture benchmark", &snapshot(None, false, None), None).is_err());
    }

    #[test]
    fn fixture_requests_reject_real_targets_raw_disks_and_active_jobs() {
        assert!(validate_fixture_request("Explain queue depth", &snapshot(Some("C:\\real-drive"), false, None), Some("fixture-target")).is_err());
        assert!(validate_fixture_request("Explain queue depth", &snapshot(None, true, None), Some("fixture-target")).is_err());
        assert!(validate_fixture_request("Explain queue depth", &snapshot(None, false, Some("job-1")), Some("fixture-target")).is_err());
    }
}

fn emit_fixture(app: &tauri::AppHandle, conversation_id: &str, request_id: &str, sequence: u64, kind: &str, text: &str) {
    use tauri::Emitter;
    let _ = app.emit("cell-stream", FixtureStreamEvent { conversation_id: conversation_id.into(), request_id: request_id.into(), sequence, kind: kind.into(), text: text.into() });
}

const MODEL_NAME: &str = "Qwen3-8B-Q4_K_M.gguf";
const MODEL_SIZE: u64 = 5_027_783_488;
const MODEL_SHA256: &str = "d98cdcbd03e17ce47681435b5150e34c1417f50b5c0019dd560e4882c5745785";
const MODEL_URL: &str = "https://huggingface.co/Qwen/Qwen3-8B-GGUF/resolve/7c41481f57cb95916b40956ab2f0b139b296d974/Qwen3-8B-Q4_K_M.gguf";

const SMALL_MODEL_NAME: &str = "Qwen3-1.7B-Q4_K_M.gguf";
const SMALL_MODEL_URL: &str = "https://huggingface.co/Qwen/Qwen3-1.7B-GGUF/resolve/main/Qwen3-1.7B-Q4_K_M.gguf";

#[derive(serde::Serialize, Clone)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub label: String,
}

fn copy_stream(
    mut input: impl std::io::Read,
    mut output: impl std::io::Write,
    expected_size: Option<u64>,
    expected_sha256: Option<&str>,
    canceled: impl Fn() -> bool,
    mut progress: impl FnMut(u64),
) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let mut hash = expected_sha256.map(|_| Sha256::new());
    let mut total = 0u64;
    let mut buffer = [0u8; 65536];
    loop {
        if canceled() { return Err("Download canceled.".into()); }
        let n = input.read(&mut buffer).map_err(|e| format!("Download interrupted: {e}"))?;
        if n == 0 { break; }
        total = total.checked_add(n as u64).ok_or("Download is too large")?;
        if let Some(limit) = expected_size {
            if total > limit { return Err("Download exceeded the expected size.".into()); }
        }
        output.write_all(&buffer[..n]).map_err(|e| format!("Cannot save download: {e}"))?;
        if let Some(h) = hash.as_mut() { h.update(&buffer[..n]); }
        progress(total);
    }
    if let Some(limit) = expected_size {
        if total != limit { return Err("Download size did not match the expected size.".into()); }
    }
    if let (Some(h), Some(expected)) = (hash, expected_sha256) {
        if format!("{:x}", h.finalize()) != expected {
            return Err("Model checksum did not match.".into());
        }
    }
    Ok(())
}

#[cfg(test)]
fn copy_verified(input: impl std::io::Read, output: impl std::io::Write, size: u64, expected: &str, canceled: impl Fn() -> bool, progress: impl FnMut(u64)) -> Result<(), String> {
    copy_stream(input, output, Some(size), Some(expected), canceled, progress)
}

fn model_directory() -> Result<PathBuf, String> {
    Ok(assistant_directory()?.join("models"))
}

fn runtime_directory() -> Result<PathBuf, String> {
    Ok(assistant_directory()?.join("bin"))
}

fn ensure_safe_dir(dir: &Path) -> Result<(), String> {
    if let Some(parent) = dir.parent() {
        if let Some(grand) = parent.parent() {
            if crate::settings::is_reparse_point(grand) { return Err("Data directory cannot be a link".into()); }
            std::fs::create_dir_all(grand).map_err(|e| format!("Cannot create directory: {e}"))?;
        }
        if crate::settings::is_reparse_point(parent) { return Err("Assistant directory cannot be a link".into()); }
        std::fs::create_dir_all(parent).map_err(|e| format!("Cannot create directory: {e}"))?;
    }
    if crate::settings::is_reparse_point(dir) { return Err("Target directory cannot be a link".into()); }
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create directory: {e}"))?;
    if crate::settings::is_reparse_point(dir) { return Err("Target directory cannot be a link".into()); }
    Ok(())
}

fn remove_file_quiet(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn download_client(timeout_secs: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 8 && attempt.url().scheme() == "https" {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .user_agent("MapIO-Cell/1.0")
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| e.to_string())
}

fn resolve_download_spec(model_id: Option<&str>, custom_url: Option<&str>) -> Result<(String, String, Option<u64>, Option<&'static str>), String> {
    if let Some(raw) = custom_url.map(str::trim).filter(|s| !s.is_empty()) {
        if !raw.starts_with("https://huggingface.co/") {
            return Err("Custom GGUF URL must start with https://huggingface.co/".into());
        }
        let path_part = raw.split('?').next().unwrap_or(raw);
        let file_name = path_part.rsplit('/').next().unwrap_or("").trim();
        if file_name.is_empty() || !file_name.to_ascii_lowercase().ends_with(".gguf") || file_name.contains("..") || file_name.contains('\\') {
            return Err("Custom URL must point directly to a .gguf file.".into());
        }
        return Ok((file_name.to_owned(), raw.to_owned(), None, None));
    }
    match model_id.unwrap_or("qwen3_8b") {
        "qwen3_1_7b" => Ok((SMALL_MODEL_NAME.to_owned(), SMALL_MODEL_URL.to_owned(), None, None)),
        _ => Ok((MODEL_NAME.to_owned(), MODEL_URL.to_owned(), Some(MODEL_SIZE), Some(MODEL_SHA256))),
    }
}

#[tauri::command]
pub fn assistant_model_destination(model_id: Option<String>) -> Result<String, String> {
    let name = if model_id.as_deref() == Some("qwen3_1_7b") { SMALL_MODEL_NAME } else { MODEL_NAME };
    Ok(model_directory()?.join(name).to_string_lossy().into_owned())
}

#[tauri::command]
pub fn assistant_cancel_download(service: State<'_, AssistantService>) -> bool {
    service.gate.cancel_generation()
}

fn find_llama_server_in_dir(dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![(dir.to_path_buf(), 0u8)];
    while let Some((cur, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&cur) else { continue; };
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            if p.is_file() && is_llama_server(&p) {
                return Some(p);
            }
            if p.is_dir() && depth < 3 {
                stack.push((p, depth + 1));
            }
        }
    }
    None
}

fn download_runtime_blocking(app: &tauri::AppHandle, cancel: &std::sync::atomic::AtomicBool) -> Result<String, String> {
    use tauri::Emitter;
    let bin_dir = runtime_directory()?;
    ensure_safe_dir(&bin_dir)?;
    if let Some(existing) = find_llama_server_in_dir(&bin_dir) {
        return Ok(existing.to_string_lossy().into_owned());
    }
    let client = download_client(600)?;
    let _ = app.emit("cell-model-download", DownloadProgress { downloaded: 0, total: None, label: "Finding latest llama-server release…".into() });
    let release: serde_json::Value = client
        .get("https://api.github.com/repos/ggml-org/llama.cpp/releases/latest")
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Could not query llama.cpp releases: {e}"))?
        .json()
        .map_err(|e| format!("Invalid release metadata from GitHub: {e}"))?;
    let assets = release.get("assets").and_then(serde_json::Value::as_array).ok_or("No assets found in llama.cpp release")?;
    let asset = if cfg!(windows) {
        assets.iter().find(|a| {
            let n = a.get("name").and_then(serde_json::Value::as_str).unwrap_or("").to_ascii_lowercase();
            n.ends_with(".zip") && n.contains("win") && n.contains("x64") && (n.contains("cpu") || n.contains("vulkan"))
        })
    } else {
        assets.iter().find(|a| {
            let n = a.get("name").and_then(serde_json::Value::as_str).unwrap_or("").to_ascii_lowercase();
            (n.ends_with(".tar.gz") || n.ends_with(".zip")) && n.contains("ubuntu") && n.contains("x64")
        })
    }.ok_or("No compatible prebuilt llama-server binary found for this platform")?;
    let url = asset.get("browser_download_url").and_then(serde_json::Value::as_str).ok_or("Release asset missing download URL")?;
    let name = asset.get("name").and_then(serde_json::Value::as_str).unwrap_or("llama-server.zip");
    let expected_size = asset.get("size").and_then(serde_json::Value::as_u64);
    let archive_path = bin_dir.join(format!("{name}.partial"));
    remove_file_quiet(&archive_path);
    let res = (|| -> Result<String, String> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&archive_path)
            .map_err(|e| format!("Cannot create runtime download file: {e}"))?;
        let mut response = client.get(url).send().and_then(|r| r.error_for_status())
            .map_err(|e| format!("Runtime download failed: {e}"))?;
        let mut last = std::time::Instant::now();
        copy_stream(
            &mut response,
            &mut file,
            expected_size,
            None,
            || cancel.load(std::sync::atomic::Ordering::Acquire),
            |total| {
                if last.elapsed() >= std::time::Duration::from_millis(250) {
                    let _ = app.emit("cell-model-download", DownloadProgress { downloaded: total, total: expected_size, label: "Downloading llama-server runtime…".into() });
                    last = std::time::Instant::now();
                }
            },
        )?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        let _ = app.emit("cell-model-download", DownloadProgress { downloaded: expected_size.unwrap_or(0), total: expected_size, label: "Extracting llama-server…".into() });
        if name.to_ascii_lowercase().ends_with(".zip") {
            let f = std::fs::File::open(&archive_path).map_err(|e| e.to_string())?;
            let mut archive = zip::ZipArchive::new(f).map_err(|e| format!("Cannot open runtime zip: {e}"))?;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
                let Some(rel) = entry.enclosed_name().map(PathBuf::from) else { continue; };
                let out_path = bin_dir.join(rel);
                if entry.is_dir() {
                    let _ = std::fs::create_dir_all(&out_path);
                } else {
                    if let Some(p) = out_path.parent() { let _ = std::fs::create_dir_all(p); }
                    let mut out = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
                    std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
                }
            }
        } else {
            let status = std::process::Command::new("tar")
                .args(["-xzf"])
                .arg(&archive_path)
                .arg("-C")
                .arg(&bin_dir)
                .status()
                .map_err(|e| format!("Cannot extract runtime archive: {e}"))?;
            if !status.success() { return Err("Extracting runtime archive failed".into()); }
        }
        remove_file_quiet(&archive_path);
        find_llama_server_in_dir(&bin_dir)
            .map(|p| p.to_string_lossy().into_owned())
            .ok_or_else(|| "Downloaded archive did not contain llama-server".into())
    })();
    if res.is_err() {
        remove_file_quiet(&archive_path);
    }
    res
}

#[tauri::command]
pub async fn assistant_download_runtime(app: tauri::AppHandle, service: State<'_, AssistantService>) -> Result<String, String> {
    if crate::local_fixture::enabled() { return Err("Runtime downloads are disabled in native fixture mode".into()); }
    let mut lease = service.gate.begin_generation()?;
    let cancel = lease.cancel_token();
    tauri::async_runtime::spawn_blocking(move || {
        let result = download_runtime_blocking(&app, &cancel);
        lease.confirm_quiescent();
        result
    }).await.map_err(|e| format!("Runtime download task failed: {e}"))?
}

#[tauri::command]
pub async fn assistant_download_model(
    app: tauri::AppHandle,
    service: State<'_, AssistantService>,
    model_id: Option<String>,
    custom_url: Option<String>,
) -> Result<String, String> {
    use tauri::Emitter;
    if crate::local_fixture::enabled() { return Err("Model downloads are disabled in native fixture mode".into()); }
    let (file_name, url, expected_size, expected_sha256) = resolve_download_spec(model_id.as_deref(), custom_url.as_deref())?;
    let mut lease = service.gate.begin_generation()?;
    let cancel = lease.cancel_token();
    tauri::async_runtime::spawn_blocking(move || {
        let result = (|| -> Result<String, String> {
            let dir = model_directory()?;
            ensure_safe_dir(&dir)?;
            let destination = dir.join(&file_name);
            let partial = dir.join(format!("{file_name}.partial"));
            if destination.exists() && !crate::settings::is_reparse_point(&destination) {
                return Ok(destination.to_string_lossy().into_owned());
            }
            if crate::settings::is_reparse_point(&destination) {
                return Err("Model destination cannot be a link".into());
            }
            remove_file_quiet(&partial);
            let res = (|| -> Result<String, String> {
                let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&partial)
                    .map_err(|e| format!("Cannot create download file: {e}"))?;
                let client = download_client(3600)?;
                let mut response = client.get(&url).send().and_then(|r| r.error_for_status())
                    .map_err(|e| format!("Model download failed: {e}"))?;
                let total_expected = expected_size.or_else(|| response.content_length());
                if let (Some(exp), Some(actual)) = (expected_size, response.content_length()) {
                    if actual != exp { return Err("Unexpected model download size from server.".into()); }
                }
                let mut last = std::time::Instant::now();
                let label = format!("Downloading {file_name}…");
                let _ = app.emit("cell-model-download", DownloadProgress { downloaded: 0, total: total_expected, label: label.clone() });
                copy_stream(
                    &mut response,
                    &mut file,
                    expected_size,
                    expected_sha256,
                    || cancel.load(std::sync::atomic::Ordering::Acquire),
                    |total| {
                        if last.elapsed() >= std::time::Duration::from_millis(250) {
                            let _ = app.emit("cell-model-download", DownloadProgress { downloaded: total, total: total_expected, label: label.clone() });
                            last = std::time::Instant::now();
                        }
                    },
                )?;
                file.sync_all().map_err(|e| e.to_string())?;
                drop(file);
                if destination.exists() || crate::settings::is_reparse_point(&destination) || crate::settings::is_reparse_point(&dir) {
                    return Err("Model destination changed during download.".into());
                }
                std::fs::hard_link(&partial, &destination).map_err(|e| format!("Cannot finalize downloaded model: {e}"))?;
                remove_file_quiet(&partial);
                Ok(destination.to_string_lossy().into_owned())
            })();
            if res.is_err() {
                remove_file_quiet(&partial);
            }
            res
        })();
        lease.confirm_quiescent();
        result
    }).await.map_err(|e| format!("Model download task failed: {e}"))?
}

fn api_key_env_var(provider: &str) -> Option<&'static str> {
    match provider {
        "openai" => Some("OPENAI_API_KEY"),
        "anthropic" => Some("ANTHROPIC_API_KEY"),
        "xai" => Some("XAI_API_KEY"),
        "gemini" => Some("GEMINI_API_KEY"),
        _ => None,
    }
}

pub fn resolve_api_key(provider: &str) -> Result<String, String> {
    if let Ok(entry) = keyring::Entry::new("com.eyesonflash.mapio", &format!("cell:{provider}")) {
        if let Ok(secret) = entry.get_password() {
            if !secret.trim().is_empty() {
                return Ok(secret.trim().to_owned());
            }
        }
    }
    if let Some(var) = api_key_env_var(provider) {
        if let Ok(val) = std::env::var(var) {
            if !val.trim().is_empty() {
                return Ok(val.trim().to_owned());
            }
        }
    }
    Ok(String::new())
}

#[derive(serde::Serialize)]
pub struct ApiKeyStatus {
    pub stored: bool,
    pub env_var: Option<String>,
}

#[tauri::command]
pub fn assistant_set_api_key(provider: String, api_key: String) -> Result<(), String> {
    if !crate::assistant_store::is_cloud_provider(&provider) {
        return Err("API keys are only supported for cloud providers".into());
    }
    let entry = keyring::Entry::new("com.eyesonflash.mapio", &format!("cell:{provider}"))
        .map_err(|e| format!("Keychain unavailable: {e}"))?;
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        let _ = entry.delete_credential();
        Ok(())
    } else {
        entry.set_password(trimmed).map_err(|e| format!("Could not save API key to OS keychain: {e}"))
    }
}

#[tauri::command]
pub fn assistant_has_api_key(provider: String) -> ApiKeyStatus {
    let stored = keyring::Entry::new("com.eyesonflash.mapio", &format!("cell:{provider}"))
        .ok()
        .and_then(|e| e.get_password().ok())
        .is_some_and(|s| !s.trim().is_empty());
    let env_var = api_key_env_var(&provider).and_then(|var| {
        std::env::var(var).ok().filter(|v| !v.trim().is_empty()).map(|_| var.to_owned())
    });
    ApiKeyStatus { stored, env_var }
}

#[derive(serde::Serialize)]
pub struct LocalModel { path: String, bytes: u64 }

#[derive(serde::Serialize)]
pub struct LocalRuntime { path: String }

/// The bounded, read-only catalog used by Cell's automatic settings picker.
///
/// This deliberately contains paths only. Discovery never opens a model,
/// starts llama-server, downloads a file, or probes a GPU.
#[derive(serde::Serialize)]
pub struct LocalModelCatalog { models: Vec<LocalModel>, runtimes: Vec<LocalRuntime> }

const DISCOVERY_MAX_ENTRIES: usize = 1024;
const DISCOVERY_MAX_DEPTH: u8 = 4;

fn is_projector_model(path: &Path) -> bool {
    path.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
        let lower = name.to_ascii_lowercase();
        lower.contains("mmproj") || lower.contains("projector")
    })
}

fn discover_models(directory: &Path) -> Result<Vec<LocalModel>, String> {
    if !directory.is_absolute() || !directory.is_dir() { return Err("Choose an existing absolute model directory".into()); }
    let mut models = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(|e| format!("Cannot read model directory: {e}"))? {
        let entry = entry.map_err(|e| format!("Cannot inspect model directory: {e}"))?;
        let path = entry.path();
        if entry.file_type().map_err(|e| format!("Cannot inspect model entry: {e}"))?.is_symlink() || crate::settings::is_reparse_point(&path) { continue; }
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")) || is_projector_model(&path) { continue; }
        let metadata = entry.metadata().map_err(|e| format!("Cannot inspect model: {e}"))?;
        if metadata.is_file() { models.push(LocalModel { path: path.to_string_lossy().into_owned(), bytes: metadata.len() }); }
    }
    models.sort_by_key(|model| {
        let name = model.path.to_ascii_lowercase();
        (!name.contains("qwen3-8b") || !name.contains("q4_k_m"), name)
    });
    Ok(models)
}

#[tauri::command]
pub async fn assistant_discover_models(directory: String) -> Result<Vec<LocalModel>, String> {
    tauri::async_runtime::spawn_blocking(move || discover_models(std::path::Path::new(&directory))).await.map_err(|e| format!("Model discovery failed: {e}"))?
}

fn add_discovery_root(roots: &mut Vec<PathBuf>, path: PathBuf) {
    if !path.is_absolute() || !path.is_dir() || crate::settings::is_reparse_point(&path) { return; }
    if !roots.iter().any(|existing| existing == &path) { roots.push(path); }
}

fn local_discovery_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);

    // Search explicit/user-managed locations before large shared caches so
    // common model folders cannot be starved by earlier cache entries.
    if let Some(override_dir) = std::env::var_os("MAPIO_MODEL_DIR") {
        add_discovery_root(&mut roots, PathBuf::from(override_dir));
    }
    // MapIO's managed location is first among the default application paths.
    if let Some(base) = local_app_data.as_ref() {
        add_discovery_root(&mut roots, base.join("MapIO").join("assistant").join("models"));
        add_discovery_root(&mut roots, base.join("MapIO").join("assistant").join("bin"));
        add_discovery_root(&mut roots, base.join("llama.cpp"));
    }
    if let Some(home) = home.as_ref() {
        add_discovery_root(&mut roots, home.join("Models"));
        add_discovery_root(&mut roots, home.join("models"));
        add_discovery_root(&mut roots, home.join("llama.cpp"));
        add_discovery_root(&mut roots, home.join(".lmstudio").join("models"));
        add_discovery_root(&mut roots, home.join(".cache").join("lm-studio").join("models"));
        add_discovery_root(&mut roots, home.join(".cache").join("huggingface").join("hub"));
        add_discovery_root(&mut roots, home.join(".local").join("share").join("mapio").join("assistant").join("models"));
        add_discovery_root(&mut roots, home.join(".local").join("share").join("mapio").join("assistant").join("bin"));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        add_discovery_root(&mut roots, PathBuf::from(xdg).join("mapio").join("assistant").join("models"));
    }
    roots
}

fn is_llama_server(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|value| value.to_str()) else { return false; };
    name.eq_ignore_ascii_case("llama-server") || name.eq_ignore_ascii_case("llama-server.exe")
}

fn scan_discovery_root(root: &Path, models: &mut Vec<LocalModel>, runtimes: &mut Vec<LocalRuntime>, budget: &mut usize) {
    if *budget == 0 || !root.is_absolute() || !root.is_dir() || crate::settings::is_reparse_point(root) { return; }
    let mut pending = vec![(root.to_path_buf(), 0u8)];
    while let Some((directory, depth)) = pending.pop() {
        if *budget == 0 || crate::settings::is_reparse_point(&directory) { continue; }
        let Ok(read_dir) = std::fs::read_dir(&directory) else { continue; };
        let mut entries = read_dir.filter_map(Result::ok).collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase());
        for entry in entries {
            if *budget == 0 { break; }
            *budget -= 1;
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else { continue; };
            let is_hf_cache = root.to_string_lossy().to_ascii_lowercase().contains("huggingface");
            if (file_type.is_symlink() || crate::settings::is_reparse_point(&path)) && !(is_hf_cache && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))) {
                continue;
            }
            if file_type.is_dir() {
                if depth < DISCOVERY_MAX_DEPTH { pending.push((path, depth + 1)); }
                continue;
            }
            if !(file_type.is_file() || (is_hf_cache && file_type.is_symlink())) { continue; }
            if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("gguf")) && !is_projector_model(&path) {
                if let Ok(metadata) = entry.metadata() { models.push(LocalModel { path: path.to_string_lossy().into_owned(), bytes: metadata.len() }); }
            } else if is_llama_server(&path) {
                runtimes.push(LocalRuntime { path: path.to_string_lossy().into_owned() });
            }
        }
    }
}

fn discover_local_catalog(roots: &[PathBuf]) -> LocalModelCatalog {
    let mut models = Vec::new();
    let mut runtimes = Vec::new();
    // Bound every root independently. A large shared cache cannot starve
    // models in a later, explicitly configured folder.
    for root in roots {
        let mut budget = DISCOVERY_MAX_ENTRIES;
        scan_discovery_root(root, &mut models, &mut runtimes, &mut budget);
    }
    // Also check PATH for llama-server.
    if let Some(path_var) = std::env::var_os("PATH") {
        let exe_name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                runtimes.push(LocalRuntime { path: candidate.to_string_lossy().into_owned() });
            }
        }
    }
    models.sort_by_key(|model| {
        let name = model.path.to_ascii_lowercase();
        (!name.contains("qwen3-8b") || !name.contains("q4_k_m"), name)
    });
    models.dedup_by(|left, right| left.path == right.path);
    runtimes.sort_by_key(|runtime| runtime.path.to_ascii_lowercase());
    runtimes.dedup_by(|left, right| left.path == right.path);
    LocalModelCatalog { models, runtimes }
}

#[tauri::command]
pub async fn assistant_discover_local_models() -> Result<LocalModelCatalog, String> {
    if crate::local_fixture::enabled() { return Ok(LocalModelCatalog { models: Vec::new(), runtimes: Vec::new() }); }
    tauri::async_runtime::spawn_blocking(|| Ok(discover_local_catalog(&local_discovery_roots()))).await.map_err(|e| format!("Local model discovery failed: {e}"))?
}

#[tauri::command]
pub async fn assistant_discover_providers() -> Result<Vec<crate::assistant_external::ProviderStatus>, String> {
    if crate::local_fixture::enabled() { return Ok(Vec::new()); }
    tauri::async_runtime::spawn_blocking(crate::assistant_external::detect_all)
        .await.map_err(|error| format!("Local provider discovery failed: {error}"))
}

#[cfg(test)]
mod discovery_tests {
    use super::*;
    #[test]
    fn benchmark_reservation_waits_for_engine_unload_and_blocks_generation() {
        let gate = Arc::new(crate::assistant_interlock::Interlock::default());
        let mut unloaded = false;
        let lease = reserve_after_unload(&gate, || { unloaded = true; Ok(()) }).unwrap();
        assert!(unloaded);
        assert!(gate.begin_generation().is_err());
        drop(lease);
        let mut generation = gate.begin_generation().unwrap();
        generation.confirm_quiescent();
    }
    #[test]
    fn benchmark_reservation_fails_closed_if_unload_fails() {
        let gate = Arc::new(crate::assistant_interlock::Interlock::default());
        assert!(reserve_after_unload(&gate, || Err("fixture failure".into())).is_err());
        assert!(gate.benchmark().is_err());
        assert!(gate.begin_generation().is_err());
    }
    #[test]
    fn external_quiescence_latch_blocks_and_cannot_override_active_work() {
        let idle_gate = Arc::new(crate::assistant_interlock::Interlock::default());
        assert!(enforce_external_quiescence(&idle_gate, true).is_err());
        assert!(idle_gate.begin_generation().is_err());
        idle_gate.clear_fault().unwrap();

        let generation_gate = Arc::new(crate::assistant_interlock::Interlock::default());
        let generation = generation_gate.begin_generation().unwrap();
        assert!(enforce_external_quiescence(&generation_gate, true).is_err());
        drop(generation);
        assert!(generation_gate.begin_generation().is_err());

        let benchmark_gate = Arc::new(crate::assistant_interlock::Interlock::default());
        let benchmark = benchmark_gate.benchmark().unwrap();
        assert!(enforce_external_quiescence(&benchmark_gate, true).is_err());
        drop(benchmark);
        assert!(benchmark_gate.benchmark().is_ok());
    }
    #[test]
    fn verified_download_fixture_rejects_truncation_tampering_and_cancellation() {
        let hash = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        let mut output = Vec::new();
        copy_verified(&b"hello"[..], &mut output, 5, hash, || false, |_| {}).unwrap();
        assert_eq!(output, b"hello");
        assert!(copy_verified(&b"hell"[..], Vec::new(), 5, hash, || false, |_| {}).is_err());
        assert!(copy_verified(&b"HELLO"[..], Vec::new(), 5, hash, || false, |_| {}).is_err());
        assert!(copy_verified(&b"hello"[..], Vec::new(), 5, hash, || true, |_| {}).is_err());
    }
    #[test]
    fn discovery_lists_gguf_without_loading_and_prefers_eight_b_q4() {
        let directory = std::env::temp_dir().join(format!("mapio-model-fixture-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let preferred = directory.join("Qwen3-8B-Q4_K_M.gguf");
        let other = directory.join("other.gguf");
        let projector = directory.join("mmproj-Gemma-4-12B.gguf");
        let unrelated = directory.join("ignore.txt");
        for path in [&preferred, &other, &projector, &unrelated] { std::fs::write(path, b"fixture").unwrap(); }
        let models = discover_models(&directory).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(std::path::Path::new(&models[0].path), preferred);
        assert_eq!(models[0].bytes, 7);
        for path in [&preferred, &other, &projector, &unrelated] { std::fs::remove_file(path).unwrap(); }
        std::fs::remove_dir(directory).unwrap();
        assert!(discover_models(std::path::Path::new("relative")).is_err());
    }

    #[test]
    fn automatic_discovery_is_bounded_and_finds_runtime_without_loading_files() {
        let directory = std::env::temp_dir().join(format!("mapio-local-discovery-{}", std::process::id()));
        let nested = directory.join("download").join("snapshot");
        let too_deep = nested.join("d3").join("d4").join("too-deep");
        std::fs::create_dir_all(&too_deep).unwrap();
        let preferred = nested.join("Qwen3-8B-Q4_K_M.gguf");
        let projector = nested.join("mmproj-Gemma-4-12B.gguf");
        let runtime = directory.join("llama-server");
        let ignored = too_deep.join("ignored.gguf");
        std::fs::write(&preferred, b"fixture model bytes").unwrap();
        std::fs::write(&projector, b"fixture projector bytes").unwrap();
        std::fs::write(&runtime, b"fixture runtime bytes").unwrap();
        std::fs::write(&ignored, b"fixture model bytes").unwrap();

        let catalog = discover_local_catalog(std::slice::from_ref(&directory));
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].path, preferred.to_string_lossy());
        assert_eq!(catalog.models[0].bytes, 19);
        assert_eq!(catalog.runtimes.len(), 1);
        assert_eq!(catalog.runtimes[0].path, runtime.to_string_lossy());

        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_large_earlier_root_cannot_starve_models_in_a_later_root() {
        let base = std::env::temp_dir().join(format!("mapio-discovery-roots-{}", std::process::id()));
        let noisy = base.join("noisy-cache");
        let expected = base.join("user-models");
        std::fs::create_dir_all(&noisy).unwrap();
        std::fs::create_dir_all(&expected).unwrap();
        for index in 0..DISCOVERY_MAX_ENTRIES {
            std::fs::write(noisy.join(format!("cache-{index:04}.bin")), b"fixture").unwrap();
        }
        let model = expected.join("locally-downloaded.gguf");
        std::fs::write(&model, b"fixture model bytes").unwrap();

        let catalog = discover_local_catalog(&[noisy, expected]);

        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].path, model.to_string_lossy());
        std::fs::remove_dir_all(base).unwrap();
    }
}

#[derive(Clone)]
pub struct AssistantService { inner: Arc<Mutex<Option<Store>>>, pub gate: Arc<crate::assistant_interlock::Interlock>, engine: crate::assistant_engine::Engine, proposals: Arc<Mutex<crate::assistant_proposals::ProposalStore>> }

pub(crate) fn reserve_after_unload(gate: &Arc<crate::assistant_interlock::Interlock>, unload: impl FnOnce() -> Result<(), String>) -> Result<crate::assistant_interlock::BenchmarkLease, String> {
    let lease = gate.benchmark()?;
    lease.fail_closed();
    unload()?;
    lease.confirm_safe();
    Ok(lease)
}

fn enforce_external_quiescence(gate: &Arc<crate::assistant_interlock::Interlock>, required: bool) -> Result<(), String> {
    if !required { return Ok(()); }
    gate.latch_fault()?;
    Err("A previous external model request may still be running. Stop it in its provider app, then acknowledge that in Cell before continuing.".into())
}

impl AssistantService {
    pub fn new() -> Self {
        let inner = Arc::new(Mutex::new(None));
        let proposals = Arc::new(Mutex::new(crate::assistant_proposals::ProposalStore::default()));
        let engine = crate::assistant_engine::Engine::new(inner.clone(), proposals.clone());
        Self { inner, gate: Arc::new(crate::assistant_interlock::Interlock::default()), engine, proposals }
    }
    pub fn shutdown(&self) { self.gate.cancel_generation(); let _ = self.engine.unload(); }
    /// Stop the warm server before any benchmark so its diagnostic logging and
    /// runtime activity cannot overlap file preparation or measurement.
    pub fn reserve_benchmark(&self) -> Result<crate::assistant_interlock::BenchmarkLease, String> {
        if !crate::local_fixture::enabled() { enforce_external_quiescence(&self.gate, self.external_quiescence_required_sync()?)?; }
        reserve_after_unload(&self.gate, || self.engine.unload())
    }
    fn external_quiescence_required_sync(&self) -> Result<bool, String> {
        let mut slot = self.inner.lock().map_err(|_| "Assistant storage lock failed")?;
        if slot.is_none() { *slot = Some(open_store()?); }
        slot.as_ref().ok_or("Assistant storage is unavailable")?.external_quiescence_required()
    }
}

pub(crate) fn assistant_directory() -> Result<PathBuf, String> {
    #[cfg(test)]
    if let Some(override_dir) = std::env::var_os("MAPIO_TEST_DATA_DIR") {
        let directory = PathBuf::from(override_dir);
        if !directory.is_absolute() || crate::settings::is_reparse_point(&directory) { return Err("Invalid fixture data directory".into()); }
        std::fs::create_dir_all(&directory).map_err(|e| format!("Cannot create fixture data directory: {e}"))?;
        if crate::settings::is_reparse_point(&directory) { return Err("Fixture data directory is a link".into()); }
        return Ok(directory);
    }
    if let Some(directory) = crate::local_fixture::assistant_data_dir()? { return Ok(directory); }
    #[cfg(test)]
    let base = crate::bench::profile_guard::data_dir().join("MapIO");
    #[cfg(all(windows, not(test)))]
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is unavailable")?).join("MapIO");
    #[cfg(all(not(windows), not(test)))]
    let base = {
        let root = if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") { PathBuf::from(xdg) } else { PathBuf::from(std::env::var_os("HOME").ok_or("HOME is unavailable")?).join(".local/share") };
        if !root.is_absolute() { return Err("XDG_DATA_HOME or HOME must resolve to an absolute path".into()); }
        root.join("mapio")
    };
    let directory = base.join("assistant");
    for path in [&base, &directory] {
        if crate::settings::is_reparse_point(path) { return Err(format!("Assistant data directory is a link: {}", path.display())); }
        std::fs::create_dir_all(path).map_err(|e| format!("Cannot create assistant data directory {}: {e}", path.display()))?;
        if crate::settings::is_reparse_point(path) { return Err(format!("Assistant data directory is a link: {}", path.display())); }
    }
    Ok(directory)
}

fn open_store() -> Result<Store, String> {
    let directory = assistant_directory()?;
    let database: PathBuf = directory.join("history.sqlite3");
    if crate::settings::is_reparse_point(&database) { return Err("Assistant history is a link".into()); }
    let journal_path: PathBuf = directory.join("history.jsonl");
    if crate::settings::is_reparse_point(&journal_path) { return Err("Assistant history journal is a link".into()); }
    let connection = rusqlite::Connection::open(&database).map_err(|e| format!("Cannot open assistant history {}: {e}", database.display()))?;
    Store::with_journal(connection, Journal::new(journal_path))
}

async fn run<T: Send + 'static>(service: AssistantService, operation: impl FnOnce(&Store) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut slot = service.inner.lock().map_err(|_| "Assistant storage lock failed".to_string())?;
        if slot.is_none() { *slot = Some(open_store()?); }
        let store = slot.as_ref().ok_or("Assistant storage could not be opened")?;
        operation(store)
    }).await.map_err(|e| format!("Assistant storage task failed: {e}"))?
}

#[tauri::command]
pub async fn assistant_external_quiescence_required(service: State<'_, AssistantService>) -> Result<bool, String> {
    let required = service.external_quiescence_required_sync()?;
    if required { service.gate.latch_fault()?; }
    Ok(required)
}

#[tauri::command]
pub async fn assistant_ack_external_quiescence(service: State<'_, AssistantService>) -> Result<(), String> {
    if !service.external_quiescence_required_sync()? { return Ok(()); }
    service.gate.latch_fault()?;
    run(service.inner().clone(), |store| store.set_external_quiescence_required(false)).await?;
    service.gate.clear_fault()
}

#[tauri::command]
pub async fn assistant_settings(service: State<'_, AssistantService>) -> Result<AssistantSettings, String> {
    run(service.inner().clone(), |store| store.settings()).await
}
#[tauri::command]
pub async fn assistant_save_settings(service: State<'_, AssistantService>, settings: AssistantSettings) -> Result<(), String> {
    let gate = service.gate.clone();
    let lease = tauri::async_runtime::spawn_blocking(move || gate.benchmark()).await.map_err(|e| format!("Cannot reserve assistant: {e}"))??;
    run(service.inner().clone(), move |store| store.save_settings(&settings)).await?;
    let engine = service.engine.clone();
    lease.fail_closed();
    let unloaded = tauri::async_runtime::spawn_blocking(move || engine.unload()).await.map_err(|e| format!("Unload task failed: {e}"));
    match unloaded {
        Ok(Ok(())) => { lease.confirm_safe(); Ok(()) },
        Ok(Err(error)) | Err(error) => Err(error)
    }
}
#[tauri::command]
pub async fn assistant_history_list(service: State<'_, AssistantService>) -> Result<Vec<String>, String> {
    run(service.inner().clone(), |store| store.conversations()).await
}
#[tauri::command]
pub async fn assistant_history_load(service: State<'_, AssistantService>, conversation_id: String) -> Result<Vec<Record>, String> {
    run(service.inner().clone(), move |store| store.recent(&conversation_id, 200)).await
}
#[tauri::command]
pub async fn assistant_history_delete(service: State<'_, AssistantService>) -> Result<(), String> {
    if service.gate.cancel_generation() { return Err("Canceling the current response; delete history again when it stops".into()); }
    run(service.inner().clone(), |store| store.delete_history()).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub async fn assistant_send(app: tauri::AppHandle, service: State<'_, AssistantService>, conversation_id: String, request_id: String, question: String, context: String, snapshot: crate::assistant_proposals::ProposalState, settings: AssistantSettings) -> Result<(), String> {
    let id_ok = |id: &str| !id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-');
    if !id_ok(&conversation_id) || !id_ok(&request_id) || question.trim().is_empty() || question.len() > 32768 || context.len() > 131072 || !snapshot.valid() {
        return Err("Invalid assistant request".into());
    }
    if crate::local_fixture::enabled() {
        let target = crate::local_fixture::target_path()?.map(|path| path.to_string_lossy().into_owned());
        validate_fixture_request(&question, &snapshot, target.as_deref())?;
        let mut fixture_lease = service.gate.begin_generation()?;
        let proposal = if fixture_start_intent(&question) {
            match service.proposals.lock().map_err(|_| "Proposal store is unavailable".to_string())
                .and_then(|mut store| store.issue(r#"{"version":1,"kind":"request_start"}"#, &snapshot)) {
                Ok((id, action)) => Some(serde_json::json!({"id": id, "action": action}).to_string()),
                Err(error) => { fixture_lease.confirm_quiescent(); return Err(error); }
            }
        } else { None };
        let answer = if proposal.is_some() {
            "Fixture assistant: I can request a benchmark start review for the synthetic target. This simulation performs no storage I/O and reports no measurements. Review the proposal, then confirm the start in MapIO.".to_string()
        } else {
            format!("Fixture assistant is active for UI acceptance. No model inference or disk I/O occurred. You asked: {}", question.trim())
        };
        let conversation = conversation_id.clone();
        let user = question.clone();
        let saved_answer = answer.clone();
        let save_result = run(service.inner().clone(), move |store| {
            store.append(&Record { conversation_id: conversation.clone(), role: "user".into(), text: user, incomplete: false })?;
            store.append(&Record { conversation_id: conversation, role: "assistant".into(), text: saved_answer, incomplete: false })
        }).await;
        fixture_lease.confirm_quiescent();
        save_result?;
        emit_fixture(&app, &conversation_id, &request_id, 1, "loading", "Preparing isolated fixture response");
        if let Some(proposal) = proposal { emit_fixture(&app, &conversation_id, &request_id, 2, "proposal", &proposal); }
        let sequence = if fixture_start_intent(&question) { 3 } else { 2 };
        emit_fixture(&app, &conversation_id, &request_id, sequence, "text", &answer);
        emit_fixture(&app, &conversation_id, &request_id, sequence + 1, "completion", "");
        let _ = context;
        let _ = settings;
        return Ok(());
    }
    enforce_external_quiescence(&service.gate, service.external_quiescence_required_sync()?)?;
    let mut lease = service.gate.begin_generation()?;
    let settings = match run(service.inner().clone(), |store| store.settings()).await {
        Ok(settings) => settings,
        Err(_) => settings,
    };
    if let Err(error) = settings.validate() { lease.confirm_quiescent(); return Err(error); }
    service.engine.send(crate::assistant_engine::Request { app, conversation_id, request_id, question, context, settings, snapshot, lease })
}
#[tauri::command]
pub fn assistant_proposal_approve(service: State<'_, AssistantService>, id: String, current: crate::assistant_proposals::ProposalState) -> Result<serde_json::Value, String> {
    let (action, target_identity) = service.proposals.lock().map_err(|_| "Proposal store is unavailable")?.approve(&id, &current)?;
    Ok(serde_json::json!({ "action": action, "target_identity": target_identity }))
}
#[tauri::command]
pub fn assistant_proposal_discard(service: State<'_, AssistantService>, id: String) -> Result<(), String> {
    service.proposals.lock().map_err(|_| "Proposal store is unavailable")?.discard(&id); Ok(())
}
#[tauri::command]
pub fn assistant_proposals_clear(service: State<'_, AssistantService>) -> Result<(), String> {
    service.proposals.lock().map_err(|_| "Proposal store is unavailable")?.clear(); Ok(())
}
#[tauri::command]
pub fn assistant_cancel(service: State<'_, AssistantService>) -> bool { service.gate.cancel_generation() }
#[tauri::command]
pub async fn assistant_unload(service: State<'_, AssistantService>) -> Result<(), String> {
    let gate = service.gate.clone();
    let engine = service.engine.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let lease = gate.benchmark()?;
        lease.fail_closed();
        let result = engine.unload();
        if result.is_ok() { lease.confirm_safe(); }
        result
    }).await.map_err(|e| format!("Unload task failed: {e}"))?
}

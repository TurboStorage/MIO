use crate::assistant_store::AssistantSettings;

pub(crate) fn scrub_environment(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.starts_with("LLAMA_") || name.starts_with("GGML_") || name.starts_with("HF_") ||
        name.ends_with("_PROXY") || matches!(name.as_str(), "CUDA_VISIBLE_DEVICES" | "HIP_VISIBLE_DEVICES" | "ROCR_VISIBLE_DEVICES" | "NVIDIA_VISIBLE_DEVICES")
}
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn ordinary_linux_user(real: u32, effective: u32) -> bool { real != 0 && real == effective }
#[cfg(any(feature = "gui", unix))]
pub fn validate_paths(settings: &AssistantSettings) -> Result<(), String> {
    let server = std::path::Path::new(&settings.executable);
    let model = std::path::Path::new(&settings.model);
    let server_link = server.ancestors().any(crate::settings::is_reparse_point);
    let model_link = model.ancestors().any(crate::settings::is_reparse_point);
    validate_path_properties_with_link_flags(server, model, server.is_file(), model.is_file(), server_link, model_link)
}
#[cfg(test)]
#[cfg(any(feature = "gui", unix))]
fn validate_path_properties(executable: &std::path::Path, model: &std::path::Path, server_file: bool, model_file: bool) -> Result<(), String> {
    validate_path_properties_with_link_flags(executable, model, server_file, model_file,
        executable.ancestors().any(crate::settings::is_reparse_point), model.ancestors().any(crate::settings::is_reparse_point))
}
fn validate_path_properties_with_link_flags(executable: &std::path::Path, model: &std::path::Path,
    server_file: bool, model_file: bool, server_link: bool, model_link: bool) -> Result<(), String> {
    if server_link || model_link { return Err("Local runtime and model paths cannot pass through symbolic links or reparse points".into()); }
    #[cfg(windows)] let expected = "llama-server.exe";
    #[cfg(not(windows))] let expected = "llama-server";
    if !executable.is_absolute() || !model.is_absolute() || !server_file || !model_file ||
        !executable.file_name().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(expected)) ||
        !model.extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("gguf")) {
        return Err("Choose an existing local llama-server executable and GGUF model by absolute path".into());
    }
    if model.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
        let lower = name.to_ascii_lowercase();
        lower.contains("mmproj") || lower.contains("projector")
    }) {
        return Err("A multimodal projector is not a standalone chat model; choose a chat GGUF or a detected local provider model".into());
    }
    #[cfg(windows)] {
        use std::path::{Component, Prefix};
        for path in [executable, model] {
            if !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))) {
                return Err("Network paths are not supported for the local runtime".into());
            }
        }
    }
    Ok(())
}

#[cfg(any(windows, test))]
pub(crate) fn quote_windows_arg(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '\\' { slashes += 1; continue; }
        if c == '"' { out.extend(std::iter::repeat_n('\\', slashes * 2 + 1)); }
        else { out.extend(std::iter::repeat_n('\\', slashes)); }
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

#[derive(Default)]
pub struct SseDecoder { pending: Vec<u8>, data: Vec<String>, data_bytes: usize }
impl SseDecoder {
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<String>, String> {
        const MAX_FRAME: usize = 1024 * 1024;
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            if end > MAX_FRAME { return Err("Assistant stream line is too large".into()); }
            let mut line: Vec<u8> = self.pending.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') { line.pop(); }
            if line.is_empty() {
                if !self.data.is_empty() { events.push(self.data.join("\n")); self.data.clear(); self.data_bytes = 0; }
            } else if let Some(mut value) = line.strip_prefix(b"data:") {
                if value.first() == Some(&b' ') { value = &value[1..]; }
                self.data_bytes = self.data_bytes.saturating_add(value.len());
                if self.data_bytes > MAX_FRAME { return Err("Assistant stream event is too large".into()); }
                self.data.push(std::str::from_utf8(value).map_err(|_| "Assistant stream is not UTF-8")?.to_string());
            }
        }
        if self.pending.len() > MAX_FRAME { return Err("Assistant stream line is too large".into()); }
        Ok(events)
    }
}

#[derive(Default)]
pub struct ToolAccumulator { calls: std::collections::BTreeMap<u64, (String, String)> }

/// Closed set of app-owned layout IDs. Cell may navigate only these views.
pub(crate) const MAPIO_TAB_IDS: &[&str] = &[
    "visualizer", "replay", "treemap", "sunburst", "routes", "river", "map3d", "files",
    "rankings", "feed", "disks", "bench", "analysis", "tuning", "memory", "gpu",
];

/// Reject unsupported action envelopes before model output crosses into the UI.
/// Profile details are additionally validated by the shared editor validator.
pub(crate) fn valid_action_envelope(arguments: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) else { return false };
    let Some(map) = value.as_object() else { return false };
    if map.get("version").and_then(|v| v.as_u64()) != Some(1) { return false; }
    let only = |keys: &[&str]| map.keys().all(|key| keys.contains(&key.as_str()));
    let safe_integer = |v: Option<&serde_json::Value>| v.and_then(|v| v.as_u64()).is_some_and(|n| n <= 9_007_199_254_740_991);
    match map.get("kind").and_then(|v| v.as_str()) {
        Some("request_start") => only(&["version", "kind"]),
        Some("request_stop") => only(&["version", "kind", "job_id"]) && map.get("job_id").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')),
        Some("select_result") => only(&["version", "kind", "result_id"]) && safe_integer(map.get("result_id")) && map.get("result_id").and_then(|v| v.as_u64()) != Some(0),
        Some("navigate_tab") => only(&["version", "kind", "tab"]) && map.get("tab").and_then(|v| v.as_str()).is_some_and(|tab| MAPIO_TAB_IDS.contains(&tab)),
        Some("propose_profile") => only(&["version", "kind", "base_revision", "profile"]) && safe_integer(map.get("base_revision")) &&
            map.get("profile").is_some_and(crate::assistant_proposals::valid_profile),
        _ => false,
    }
}
impl ToolAccumulator {
    pub fn push(&mut self, json: &str) -> Result<Vec<String>, String> {
        let value: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("Malformed assistant stream: {e}"))?;
        let choices = value.get("choices").and_then(|v| v.as_array()).ok_or("Assistant stream has no choices")?;
        for choice in choices {
            if let Some(calls) = choice.pointer("/delta/tool_calls").and_then(|v| v.as_array()) {
                for call in calls {
                    let index = call.get("index").and_then(|v| v.as_u64()).ok_or("Tool call has no index")?;
                    if index > 15 { return Err("Too many tool calls".into()); }
                    let entry = self.calls.entry(index).or_default();
                    if let Some(name) = call.pointer("/function/name").and_then(|v| v.as_str()) { entry.0.push_str(name); }
                    if let Some(args) = call.pointer("/function/arguments").and_then(|v| v.as_str()) { entry.1.push_str(args); }
                    if entry.0.len() > 128 || entry.1.len() > 1024 * 1024 { return Err("Tool call is too large".into()); }
                }
            }
            if choice.get("finish_reason").and_then(|v| v.as_str()) == Some("tool_calls") {
                let calls = std::mem::take(&mut self.calls);
                let mut complete = Vec::new();
                for (_, (name, arguments)) in calls {
                    if name != "mapio_action" || !valid_action_envelope(&arguments) {
                        return Err("Assistant returned an incomplete or unsupported action".into());
                    }
                    complete.push(arguments);
                }
                return Ok(complete);
            }
            if choice.get("finish_reason").and_then(|v| v.as_str()).is_some() { self.calls.clear(); }
        }
        Ok(Vec::new())
    }
}

pub fn text_delta(json: &str) -> Result<Option<String>, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("Malformed assistant stream: {e}"))?;
    let choices = value.get("choices").and_then(|v| v.as_array()).ok_or("Assistant stream has no choices")?;
    Ok(choices.first().and_then(|v| v.pointer("/delta/content")).and_then(|v| v.as_str()).map(str::to_owned))
}
pub fn finish_reason(json: &str) -> Result<Option<String>, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("Malformed assistant stream: {e}"))?;
    Ok(value.pointer("/choices/0/finish_reason").and_then(|v| v.as_str()).map(str::to_owned))
}
pub fn output_budget(context: usize, input_tokens: usize) -> Result<usize, String> {
    let remaining = context.saturating_sub(input_tokens.saturating_add(256));
    if remaining < 128 { return Err("The conversation is too large for the local model context; start a new chat or reduce the context".into()); }
    Ok(remaining.min(2048))
}

pub fn server_args(settings: &AssistantSettings, port: u16, key: &str) -> Result<Vec<String>, String> {
    settings.validate()?;
    if settings.model.is_empty() || port == 0 || key.len() < 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid local runtime configuration".into());
    }
    let layers = match settings.acceleration.as_str() {
        "cpu" => "0".to_string(),
        "layers" => settings.gpu_layers.to_string(),
        _ => "auto".to_string(),
    };
    Ok(vec!["--offline".into(), "--host".into(), "127.0.0.1".into(), "--port".into(), port.to_string(),
        "--api-key".into(), key.into(), "--parallel".into(), "1".into(), "--no-webui".into(),
        "--no-agent".into(), "--no-ui-mcp-proxy".into(), "--model".into(), settings.model.clone(),
        "--ctx-size".into(), settings.context.to_string(), "--cache-type-k".into(), settings.kv_cache.clone(),
        "--cache-type-v".into(), settings.kv_cache.clone(), "--gpu-layers".into(), layers,
        "--fit-target".into(), "1024".into()])
}

/// Logging arguments for llama-server. An elevated MapIO starts the child through CreateProcessWithTokenW, which passes
/// no usable standard handles, so the child opens its own log by path. llama.cpp opens `--log-file` with fopen "w" and
/// writes JSON lines to it when `--log-jsonl` is set (common/log.cpp). Unelevated launches keep the inherited log only.
#[cfg(any(feature = "gui", test))]
pub(crate) fn runtime_log_args(elevated: bool, log_path: &std::path::Path) -> Result<Vec<String>, String> {
    let mut args = vec!["--log-verbosity".to_string(), "4".to_string(), "--log-jsonl".to_string()];
    if elevated {
        let path = log_path.to_str().ok_or("Assistant log path is not valid text")?;
        args.extend(["--log-file".to_string(), path.to_string()]);
    }
    Ok(args)
}

/// Runs a launch that was given the freshly created log. When the launch fails, the child never started, so nothing
/// else uses the log and it is removed (the Windows and Linux spawns drop their log handle before returning Err).
#[cfg(any(feature = "gui", test))]
pub(crate) fn launch_or_discard_log<T>(log_path: &std::path::Path, launch: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    launch().inspect_err(|_| { let _ = std::fs::remove_file(log_path); })
}

#[cfg(all(feature = "gui", windows))]
use crate::assistant_process_windows as process;
#[cfg(all(feature = "gui", target_os = "linux"))]
use crate::assistant_process_linux as process;

/// This must be constructed and owned by a long-lived dedicated thread. On Linux
/// the parent-death signal is tied to the thread that created the child.
#[cfg(feature = "gui")]
pub struct Runtime {
    pub server: std::sync::Arc<std::sync::Mutex<process::OwnedServer>>,
    pub endpoint: String,
    pub key: String,
    pub settings: AssistantSettings,
    pub log_path: std::path::PathBuf,
    /// True when the child was started through the elevated (token) branch and reads its own `--log-file`.
    pub elevated: bool,
}
#[cfg(feature = "gui")]
impl Runtime {
    pub fn start(settings: AssistantSettings) -> Result<Self, String> {
        validate_paths(&settings)?;
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).map_err(|e| format!("Cannot reserve a local port: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes).map_err(|e| format!("Cannot create a runtime authentication key: {e}"))?;
        let key: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut args = server_args(&settings, port, &key)?;
        let logs = crate::assistant_service::assistant_directory()?.join("logs");
        if crate::settings::is_reparse_point(&logs) { return Err("Assistant log directory is a link".into()); }
        std::fs::create_dir_all(&logs).map_err(|e| format!("Cannot create assistant log directory: {e}"))?;
        if crate::settings::is_reparse_point(&logs) { return Err("Assistant log directory is a link".into()); }
        let mut nonce = [0u8; 16];
        getrandom::getrandom(&mut nonce).map_err(|_| "Cannot create a log identifier")?;
        let log_name: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let log_path = logs.join(format!("runtime-{log_name}.log"));
        let elevated = process::elevated_launch()?;
        args.extend(runtime_log_args(elevated, &log_path)?);
        // ACL assumption for the elevated path: this file is created by an elevated MapIO inside the user-profile log
        // folder, so it inherits the folder's ACE for the desktop user and the child (unelevated, same SID) can open it
        // with write access by path. Default Rust sharing (read|write|delete) lets the child open it while this handle
        // is still open; this handle is dropped when spawn returns. If the child cannot open it, the log stays empty and
        // summarize_offload reports the offload as unknown, not absent.
        let log_file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&log_path).map_err(|e| format!("Cannot create assistant log: {e}"))?;
        drop(listener);
        let server = launch_or_discard_log(&log_path, || process::spawn(&settings.executable, &args, Some(log_file)))?;
        Ok(Self { server: std::sync::Arc::new(std::sync::Mutex::new(server)), endpoint: format!("http://127.0.0.1:{port}"), key, settings, log_path, elevated })
    }

    pub fn wait_ready(&mut self, canceled: &std::sync::atomic::AtomicBool) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        let client = reqwest::blocking::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(2)).build().map_err(|e| e.to_string())?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
        loop {
            if canceled.load(Ordering::Acquire) { return Err("Canceled while loading the local model".into()); }
            if !self.server.lock().map_err(|_| "Runtime lock failed")?.alive()? { return Err("Local runtime exited while loading; check the executable and model".into()); }
            if let Ok(response) = client.get(format!("{}/health", self.endpoint)).bearer_auth(&self.key).send() {
                if response.status().is_success() { return Ok(()); }
            }
            if std::time::Instant::now() >= deadline { return Err("Local model loading timed out".into()); }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    pub fn offload_report(&self) -> Result<String, String> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(&self.log_path).map_err(|e| format!("Cannot read runtime diagnostics: {e}"))?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(RUNTIME_LOG_WINDOW))).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(RUNTIME_LOG_WINDOW).read_to_end(&mut bytes).map_err(|e| format!("Cannot read runtime diagnostics: {e}"))?;
        Ok(summarize_offload(&String::from_utf8_lossy(&bytes), self.elevated, window_covers_whole_log(len)))
    }
}

/// Bytes at the end of the runtime log that `offload_report` reads.
const RUNTIME_LOG_WINDOW: u64 = 1_048_576;

/// The read window holds the whole log only when the file is no longer than the window.
fn window_covers_whole_log(file_len: u64) -> bool { file_len <= RUNTIME_LOG_WINDOW }

/// `covers_load` is true only when the window held the whole log (see `window_covers_whole_log`).
pub fn summarize_offload(log: &str, elevated: bool, _covers_load: bool) -> String {
    // An elevated child that could not open its log leaves it empty; that is unknown, never proof of no offload.
    if elevated && log.trim().is_empty() { return "GPU offload unknown: the runtime log is empty.".into(); }
    let lines: Vec<_> = log.lines().filter_map(|line| {
        let entry: serde_json::Value = serde_json::from_str(line).ok()?;
        if entry.get("type")?.as_str()? != "log" || entry.get("level")?.as_str()? != "info" { return None; }
        let message = entry.get("msg")?.as_str()?.trim();
        if message.contains(['\r', '\n']) { return None; }
        let lower = message.to_ascii_lowercase();
        let prefix = lower.split(':').next()?;
        if !["common_param", "common_params_fit_impl", "llama_prepare_model_devices", "load_tensors", "llama_context", "llama_kv_cache", "init_rotation", "llama_memory_recurrent", "sched_reserve"].iter().any(|name| prefix.ends_with(name)) { return None; }
        let relevant = (lower.contains("offloaded") && lower.contains("layers")) ||
            ((lower.contains("buffer size") || lower.contains("mib free")) && ["cuda", "vulkan", "rocm", "sycl", "gpu"].iter().any(|name| lower.contains(name))) ||
            lower.contains("projected to use") || lower.contains("will leave");
        relevant.then(|| message.chars().take(240).collect::<String>())
    }).take(8).collect();
    if !lines.is_empty() { return lines.join("; "); }
    // A short file or an unrelated log entry does not prove that the model-load diagnostics were captured.
    // An elevated launch without recognizable offload lines therefore remains unknown.
    if !elevated { "Actual GPU offload was not reported by the local runtime.".into() }
    else { "GPU offload unknown: the elevated runtime log does not prove the load phase was read.".into() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn server_runs_offline_on_loopback_with_one_slot_and_authentication() {
        let settings = AssistantSettings { model: "fixture.gguf".into(), ..Default::default() };
        let args = server_args(&settings, 12345, "0123456789abcdef0123456789abcdef").unwrap();
        for pair in [["--host", "127.0.0.1"], ["--port", "12345"], ["--parallel", "1"], ["--api-key", "0123456789abcdef0123456789abcdef"], ["--fit-target", "1024"], ["--cache-type-k", "q8_0"], ["--cache-type-v", "q8_0"]] {
            assert!(args.windows(2).any(|item| item == pair));
        }
        for flag in ["--offline", "--no-webui", "--no-agent", "--no-ui-mcp-proxy"] { assert!(args.iter().any(|item| item == flag)); }
    }
    #[test]
    fn malformed_settings_and_tokens_are_refused() {
        let settings = AssistantSettings { context: 0, model: "fixture.gguf".into(), ..Default::default() };
        assert!(server_args(&settings, 12345, "0123456789abcdef0123456789abcdef").is_err());
        assert!(server_args(&AssistantSettings::default(), 0, "bad").is_err());
    }
    #[test]
    fn runtime_environment_does_not_inherit_llama_or_proxy_overrides() {
        for name in ["LLAMA_ARG_MODEL", "llama_api_key", "GGML_CUDA_VISIBLE_DEVICES", "HTTP_PROXY", "https_proxy", "NO_PROXY", "HF_TOKEN"] {
            assert!(scrub_environment(name), "{name}");
        }
        assert!(!scrub_environment("SYSTEMROOT"));
        assert!(!scrub_environment("PATH"));
    }
    #[test]
    fn sse_chunks_preserve_split_utf8_and_only_emit_complete_events() {
        let mut decoder = SseDecoder::default();
        let bytes = "data: {\"text\":\"café\"}\r\n\r\ndata: [DONE]\n\n".as_bytes();
        let split = bytes.iter().position(|b| *b == 0xc3).unwrap() + 1;
        assert!(decoder.feed(&bytes[..split]).unwrap().is_empty());
        let events = decoder.feed(&bytes[split..]).unwrap();
        assert_eq!(events, vec!["{\"text\":\"café\"}", "[DONE]"]);
    }
    #[test]
    fn incomplete_tool_arguments_are_never_emitted_as_an_event() {
        let mut decoder = SseDecoder::default();
        assert!(decoder.feed(b"data: {\"tool_calls\": [").unwrap().is_empty());
    }
    #[test]
    fn windows_arguments_keep_spaces_quotes_and_trailing_backslashes_inside_one_argument() {
        assert_eq!(quote_windows_arg(r#"C:\folder with space\model.gguf"#), r#""C:\folder with space\model.gguf""#);
        assert_eq!(quote_windows_arg("x\"y\\"), "\"x\\\"y\\\\\"");
        assert_eq!(quote_windows_arg(""), "\"\"");
    }
    #[test]
    fn linux_launch_requires_the_ordinary_user_identity() {
        assert!(ordinary_linux_user(1000, 1000));
        assert!(!ordinary_linux_user(0, 0));
        assert!(!ordinary_linux_user(1000, 0));
    }
    #[test]
    #[cfg(any(feature = "gui", unix))]
    fn missing_or_relative_runtime_and_model_paths_are_rejected() {
        let settings = AssistantSettings { executable: "llama-server".into(), model: "model.gguf".into(), ..Default::default() };
        assert!(validate_paths(&settings).is_err());
        let settings = AssistantSettings { executable: std::env::current_exe().unwrap().to_string_lossy().into_owned(), model: "missing.gguf".into(), ..Default::default() };
        assert!(validate_paths(&settings).is_err());
    }
    #[test]
    #[cfg(any(feature = "gui", unix))]
    fn explicit_local_server_and_gguf_files_are_accepted() {
        #[cfg(windows)] let (server, model) = (r"C:\fixture\llama-server.exe", r"C:\fixture\model.gguf");
        #[cfg(unix)] let (server, model) = ("/fixture/llama-server", "/fixture/model.gguf");
        assert!(validate_path_properties(std::path::Path::new(server), std::path::Path::new(model), true, true).is_ok());
        assert!(validate_path_properties(std::path::Path::new(server), std::path::Path::new(model), true, false).is_err());
        let projector = std::path::Path::new(model).with_file_name("mmproj-Gemma-4.gguf");
        let error = validate_path_properties(std::path::Path::new(server), &projector, true, true).unwrap_err();
        assert!(error.contains("projector"), "{error}");
    }
    #[test]
    fn configured_runtime_and_model_paths_reject_link_components() {
        #[cfg(windows)] let (server, model) = (r"C:\fixture\llama-server.exe", r"C:\fixture\model.gguf");
        #[cfg(unix)] let (server, model) = ("/fixture/llama-server", "/fixture/model.gguf");
        assert!(validate_path_properties_with_link_flags(std::path::Path::new(server), std::path::Path::new(model), true, true, true, false).is_err());
        assert!(validate_path_properties_with_link_flags(std::path::Path::new(server), std::path::Path::new(model), true, true, false, true).is_err());
    }
    #[test]
    fn tool_arguments_are_only_returned_after_explicit_complete_tool_finish() {
        let mut calls = ToolAccumulator::default();
        assert!(calls.push(r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"mapio_action","arguments":"{\"version\":1,"}}]},"finish_reason":null}]}"#).unwrap().is_empty());
        assert!(calls.push(r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"kind\":\"request_start\"}"}}]},"finish_reason":null}]}"#).unwrap().is_empty());
        assert_eq!(calls.push(r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#).unwrap(), vec![r#"{"version":1,"kind":"request_start"}"#]);
    }
    #[test]
    fn unfinished_or_malformed_tool_arguments_cannot_become_actions() {
        let mut calls = ToolAccumulator::default();
        calls.push(r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"mapio_action","arguments":"{\"version\":"}}]},"finish_reason":null}]}"#).unwrap();
        assert!(calls.push(r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#).is_err());
    }
    #[test]
    fn action_envelopes_reject_targets_unknown_fields_and_invalid_ids() {
        assert!(valid_action_envelope(r#"{"version":1,"kind":"request_start"}"#));
        assert!(!valid_action_envelope(r#"{"version":1,"kind":"request_start","target":"C:"}"#));
        assert!(!valid_action_envelope(r#"{"version":1,"kind":"request_stop","job_id":"../other"}"#));
        assert!(!valid_action_envelope(r#"{"version":1,"kind":"select_result","result_id":0}"#));
        assert!(!valid_action_envelope(r#"{"version":1,"kind":"unknown"}"#));
        assert!(!valid_action_envelope(r#"{"version":1,"kind":"propose_profile","base_revision":0,"profile":{}}"#));
        assert!(valid_action_envelope(r#"{"version":1,"kind":"navigate_tab","tab":"bench"}"#));
        assert!(!valid_action_envelope(r#"{"version":1,"kind":"navigate_tab","tab":"https://example.test"}"#));
        assert!(!valid_action_envelope(r#"{"version":1,"kind":"navigate_tab","tab":"bench","url":"https://example.test"}"#));
    }
    #[test]
    fn text_stream_extracts_content_without_treating_tool_arguments_as_prose() {
        assert_eq!(text_delta(r#"{"choices":[{"delta":{"content":"hello"}}]}"#).unwrap(), Some("hello".into()));
        assert_eq!(text_delta(r#"{"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"run"}}]}}]}"#).unwrap(), None);
        assert!(text_delta("not json").is_err());
    }
    #[test]
    fn token_budget_reserves_template_space_and_rejects_overflow() {
        assert_eq!(output_budget(4096, 2000).unwrap(), 1840);
        assert!(output_budget(4096, 3800).is_err());
    }
    #[test]
    fn runtime_report_only_includes_offload_diagnostics() {
        let report = summarize_offload("{\"type\":\"log\",\"level\":\"info\",\"msg\":\"prompt: private text\\nload_tensors: offloaded 99/99 layers to GPU\"}\n{\"type\":\"log\",\"level\":\"info\",\"msg\":\"load_tensors: offloaded 33/33 layers to GPU\"}\n{\"type\":\"log\",\"level\":\"info\",\"msg\":\"load_tensors: CUDA0 model buffer size = 4096 MiB\"}\n", false, true);
        assert!(report.contains("33/33"));
        assert!(report.contains("4096 MiB"));
        assert!(!report.contains("private text"));
        assert!(!report.contains("99/99"));
        assert!(summarize_offload("no gpu details", false, false).contains("not reported"));
    }
    #[test]
    fn empty_log_from_an_elevated_launch_is_unknown_not_absent() {
        // An elevated child cannot write to inherited handles, so an empty log says nothing about the GPU.
        for empty in ["", "  \n"] {
            let report = summarize_offload(empty, true, true);
            assert!(report.contains("GPU offload unknown: the runtime log is empty"), "{report}");
            assert!(!report.contains("not reported"), "{report}");
        }
        // Unelevated launches keep the old wording, so their behaviour does not change.
        assert!(summarize_offload("", false, false).contains("not reported"));
    }
    #[test]
    fn elevated_content_without_offload_lines_is_unknown_unless_the_load_phase_is_proven() {
        // Text that is not JSON log entries proves nothing about the load phase, so absence is unknown.
        let report = summarize_offload("no gpu details", true, true);
        assert!(report.starts_with("GPU offload unknown"), "{report}");
        assert!(!report.contains("not reported"), "{report}");
        // A build-info line alone does not prove that model-load diagnostics were captured.
        let small = "{\"type\":\"log\",\"level\":\"info\",\"msg\":\"common_init: build info\"}\n";
        let report = summarize_offload(small, true, true);
        assert!(report.starts_with("GPU offload unknown"), "{report}");
        // The same parsed entries from a file longer than the window: load lines may sit before the window.
        let report = summarize_offload(small, true, false);
        assert!(report.starts_with("GPU offload unknown"), "{report}");
        assert!(!report.contains("not reported"), "{report}");
    }
    #[test]
    fn oversized_elevated_log_still_reports_offload_lines_inside_the_window() {
        let line = "{\"type\":\"log\",\"level\":\"info\",\"msg\":\"load_tensors: offloaded 33/33 layers to GPU\"}\n";
        let report = summarize_offload(line, true, false);
        assert!(report.contains("33/33"), "{report}");
    }
    #[test]
    fn runtime_log_window_covers_the_whole_file_only_when_the_file_fits() {
        assert!(window_covers_whole_log(0));
        assert!(window_covers_whole_log(RUNTIME_LOG_WINDOW));
        assert!(!window_covers_whole_log(RUNTIME_LOG_WINDOW + 1));
    }
    #[test]
    fn failed_launch_removes_the_log_it_created_and_keeps_it_after_success() {
        let Some(dir) = crate::bench::scratch_dir("runtime-log") else { return; };
        let failed = dir.join("runtime-failed.log");
        std::fs::write(&failed, b"").unwrap();
        let result: Result<(), String> = launch_or_discard_log(&failed, || Err("spawn refused".into()));
        assert!(result.is_err());
        assert!(!failed.exists(), "a launch that never started must not leave its log behind");
        let started = dir.join("runtime-started.log");
        std::fs::write(&started, b"").unwrap();
        assert_eq!(launch_or_discard_log(&started, || Ok(7)).unwrap(), 7);
        assert!(started.exists(), "a successful launch keeps its log");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn elevated_launch_names_the_log_file_by_exact_path() {
        let path = std::path::Path::new("fixture dir").join("logs").join("runtime-00ff.log");
        let text = path.to_str().unwrap();
        let args = runtime_log_args(true, &path).unwrap();
        let at = args.iter().position(|arg| arg == "--log-file").expect("--log-file present");
        assert_eq!(args.get(at + 1).map(String::as_str), Some(text), "path follows --log-file");
        assert_eq!(args.iter().filter(|arg| arg.as_str() == text).count(), 1, "path is one argv element");
        assert_eq!(quote_windows_arg(&args[at + 1]), format!("\"{text}\""), "quoted as one command-line argument");
        assert!(args.iter().any(|arg| arg == "--log-jsonl"), "JSONL lines still go to the file");
    }
    #[test]
    fn unelevated_launch_keeps_the_inherited_log_arguments() {
        let path = std::path::Path::new("fixture dir").join("logs").join("runtime-00ff.log");
        let args = runtime_log_args(false, &path).unwrap();
        assert_eq!(args, vec!["--log-verbosity".to_string(), "4".to_string(), "--log-jsonl".to_string()]);
        assert!(!args.iter().any(|arg| arg == "--log-file" || arg.contains("fixture dir")));
    }
    #[test]
    fn stream_finish_reason_distinguishes_truncation() {
        assert_eq!(finish_reason(r#"{"choices":[{"finish_reason":"length"}]}"#).unwrap().as_deref(), Some("length"));
        assert_eq!(finish_reason(r#"{"choices":[{"finish_reason":null}]}"#).unwrap(), None);
    }
    #[cfg(all(feature = "gui", windows))]
    #[test]
    fn configured_model_inference_fixture() {
        let (Ok(executable), Ok(model)) = (std::env::var("MAPIO_TEST_SERVER"), std::env::var("MAPIO_TEST_MODEL")) else { return; };
        if executable.is_empty() || model.is_empty() { return; }
        let acceleration = std::env::var("MAPIO_TEST_ACCELERATION").unwrap_or_else(|_| "layers".into());
        assert!(matches!(acceleration.as_str(), "cpu" | "auto" | "layers"));
        let settings = AssistantSettings { executable, model, acceleration: acceleration.clone(), gpu_layers: if acceleration == "layers" { 99 } else { 0 }, ..Default::default() };
        let started = std::time::Instant::now();
        let mut runtime = Runtime::start(settings).expect("start local runtime");
        runtime.wait_ready(&std::sync::atomic::AtomicBool::new(false)).expect("load local model");
        let load = started.elapsed();
        let report = runtime.offload_report().expect("read runtime offload report");
        eprintln!("Runtime report: {report}");
        if acceleration == "layers" { assert!(!report.contains("not reported"), "GPU offload was not confirmed by runtime diagnostics"); }
        let client = reqwest::blocking::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(10)).build().unwrap();
        let slots: serde_json::Value = client.get(format!("{}/slots", runtime.endpoint)).bearer_auth(&runtime.key).send().unwrap().error_for_status().unwrap().json().unwrap();
        assert!(slots[0]["n_ctx"].as_u64().unwrap_or(0) >= 512, "slot context unavailable: {slots}");
        let tokens: serde_json::Value = client.post(format!("{}/tokenize", runtime.endpoint)).bearer_auth(&runtime.key).json(&serde_json::json!({"content":"Cell benchmark fixture", "add_special":true})).send().unwrap().error_for_status().unwrap().json().unwrap();
        assert!(!tokens["tokens"].as_array().unwrap().is_empty());
        let template_request = serde_json::json!({"chat_template_kwargs":{"enable_thinking":false},"tools":[{"type":"function","function":{"name":"mapio_action","description":"Request review of a test start","parameters":{"type":"object","properties":{"version":{"type":"integer","const":1},"kind":{"type":"string","enum":["request_start"]}},"required":["version","kind"],"additionalProperties":false}}}],"messages":[{"role":"user","content":"Request review of a test start using the tool."}]});
        let template: serde_json::Value = client.post(format!("{}/apply-template", runtime.endpoint)).bearer_auth(&runtime.key).json(&template_request).send().unwrap().error_for_status().unwrap().json().unwrap();
        let prompt = template["prompt"].as_str().expect("rendered prompt");
        assert!(prompt.contains("mapio_action"), "rendered template omitted tool schema");
        let templated_tokens: serde_json::Value = client.post(format!("{}/tokenize", runtime.endpoint)).bearer_auth(&runtime.key).json(&serde_json::json!({"content":prompt,"add_special":true,"parse_special":true})).send().unwrap().error_for_status().unwrap().json().unwrap();
        assert!(!templated_tokens["tokens"].as_array().unwrap().is_empty());
        let response = reqwest::blocking::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(180)).build().unwrap()
            .post(format!("{}/v1/chat/completions", runtime.endpoint)).bearer_auth(&runtime.key)
            .json(&serde_json::json!({"stream":false,"max_tokens":8,"chat_template_kwargs":{"enable_thinking":false},"messages":[{"role":"user","content":"Reply with the word ready."}]}))
            .send().unwrap().error_for_status().unwrap().json::<serde_json::Value>().unwrap();
        assert!(!response.pointer("/choices/0/message/content").and_then(|v| v.as_str()).unwrap_or("").is_empty(), "no generated content: {response}");
        let action = reqwest::blocking::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(180)).build().unwrap()
            .post(format!("{}/v1/chat/completions", runtime.endpoint)).bearer_auth(&runtime.key)
            .json(&serde_json::json!({"stream":false,"max_tokens":128,"temperature":0,"chat_template_kwargs":{"enable_thinking":false},"tools":[{"type":"function","function":{"name":"mapio_action","description":"Request review of a test start","parameters":{"type":"object","properties":{"version":{"type":"integer","const":1},"kind":{"type":"string","enum":["request_start"]}},"required":["version","kind"],"additionalProperties":false}}}],"tool_choice":"required","messages":[{"role":"user","content":"Request review of a test start using the tool."}]}))
            .send().unwrap().error_for_status().unwrap().json::<serde_json::Value>().unwrap();
        let call = &action["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(call["name"], "mapio_action", "no structured action: {action}");
        let arguments: serde_json::Value = serde_json::from_str(call["arguments"].as_str().expect("tool arguments")).expect("complete tool JSON");
        assert_eq!(arguments["kind"], "request_start");
        let mut stream = reqwest::blocking::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(180)).build().unwrap()
            .post(format!("{}/v1/chat/completions", runtime.endpoint)).bearer_auth(&runtime.key)
            .json(&serde_json::json!({"stream":true,"max_tokens":128,"temperature":0,"chat_template_kwargs":{"enable_thinking":false},"tools":[{"type":"function","function":{"name":"mapio_action","description":"Request review of a test start","parameters":{"type":"object","properties":{"version":{"type":"integer","const":1},"kind":{"type":"string","enum":["request_start"]}},"required":["version","kind"],"additionalProperties":false}}}],"tool_choice":"required","messages":[{"role":"user","content":"Request review of a test start using the tool."}]}))
            .send().unwrap().error_for_status().unwrap();
        let mut decoder = SseDecoder::default();
        let mut accumulator = ToolAccumulator::default();
        let mut calls = Vec::new();
        let mut fixture_events = Vec::new();
        let mut completed = false;
        let mut buffer = [0u8; 8192];
        loop {
            use std::io::Read;
            let n = stream.read(&mut buffer).unwrap();
            if n == 0 { break; }
            for event in decoder.feed(&buffer[..n]).unwrap() {
                if event == "[DONE]" { completed = true; break; }
                fixture_events.push(event.clone());
                calls.extend(accumulator.push(&event).unwrap());
            }
            if completed { break; }
        }
        assert!(completed, "stream ended before completion");
        assert_eq!(calls.len(), 1, "stream did not return one complete action: {fixture_events:?}");
        assert_eq!(serde_json::from_str::<serde_json::Value>(&calls[0]).unwrap()["kind"], "request_start");
        let snapshot = crate::assistant_proposals::ProposalState { profile_revision: 1, target_revision: 1, target: Some("fixture-target".into()), raw: false, job_id: None, result_ids: vec![] };
        let mut proposals = crate::assistant_proposals::ProposalStore::default();
        let (id, _) = proposals.issue(&calls[0], &snapshot).expect("issue reviewed action");
        assert_eq!(proposals.approve(&id, &snapshot).unwrap().0["kind"], "request_start");
        assert!(proposals.approve(&id, &snapshot).is_err(), "proposal was reusable");
        eprintln!("Model requested acceleration {acceleration}; loaded in {:.2}s; total {:.2}s", load.as_secs_f64(), started.elapsed().as_secs_f64());
        let gate = std::sync::Arc::new(crate::assistant_interlock::Interlock::default());
        let lease = crate::assistant_service::reserve_after_unload(&gate, || runtime.server.lock().unwrap().shutdown()).expect("reserve fixture after reaping owned runtime");
        assert!(!runtime.server.lock().unwrap().alive().unwrap(), "owned runtime remains alive");
        assert!(gate.begin_generation().is_err(), "generation started during benchmark reservation");
        drop(lease);
    }
}

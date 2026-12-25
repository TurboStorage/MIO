//! Read-only adapters for local model servers that MapIO does not own.
//!
//! Endpoints are fixed to loopback defaults. The engine starts Ollama on demand,
//! without pulling models or stopping an existing provider. Wire decoders
//! are fixture-testable without a live server.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const OLLAMA_ENDPOINT: &str = "http://127.0.0.1:11434";
pub const MAX_MODELS: usize = 128;
pub const MAX_MODEL_RESPONSE_BYTES: usize = 512 * 1024;
pub const MAX_STREAM_LINE: usize = 1024 * 1024;
const MAX_STREAM_EVENT_BYTES: usize = 1024 * 1024;
const MAX_MODEL_NAME: usize = 512;
const MAX_TOOL_NAME: usize = 128;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind { Ollama, LmStudio, Jan, Localai, Vllm, Gpt4all }

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ExternalModel { pub name: String, pub bytes: Option<u64>, pub owner: Option<String>, pub chat_capable: Option<bool> }

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProviderStatus {
    pub kind: ProviderKind,
    pub endpoint: String,
    pub installed: bool,
    pub reachable: bool,
    pub models: Vec<ExternalModel>,
    pub error: Option<String>,
}

pub fn fixed_endpoint(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::Ollama => OLLAMA_ENDPOINT,
        ProviderKind::LmStudio => "http://127.0.0.1:1234/v1",
        ProviderKind::Jan => "http://127.0.0.1:1337/v1",
        ProviderKind::Localai => "http://127.0.0.1:8080/v1",
        ProviderKind::Vllm => "http://127.0.0.1:8000/v1",
        ProviderKind::Gpt4all => "http://127.0.0.1:4891/v1",
    }
}

pub fn from_id(id: &str) -> Option<ProviderKind> {
    Some(match id { "ollama" => ProviderKind::Ollama, "lm_studio" => ProviderKind::LmStudio, "jan" => ProviderKind::Jan, "localai" => ProviderKind::Localai, "vllm" => ProviderKind::Vllm, "gpt4all" => ProviderKind::Gpt4all, _ => return None })
}

fn provider_executable_names(kind: ProviderKind) -> &'static [&'static str] {
    #[cfg(windows)]
    { match kind {
        ProviderKind::Ollama => &["ollama.exe"], ProviderKind::LmStudio => &["lms.exe", "LM Studio.exe"],
        ProviderKind::Jan => &["jan.exe", "Jan.exe"], ProviderKind::Localai => &["local-ai.exe", "localai.exe"],
        ProviderKind::Vllm => &["vllm.exe"], ProviderKind::Gpt4all => &["gpt4all.exe", "GPT4All.exe"],
    } }
    #[cfg(unix)]
    { match kind {
        ProviderKind::Ollama => &["ollama"], ProviderKind::LmStudio => &["lms"], ProviderKind::Jan => &["jan"],
        ProviderKind::Localai => &["local-ai", "localai"], ProviderKind::Vllm => &["vllm"],
        ProviderKind::Gpt4all => &["gpt4all"],
    } }
}

fn provider_installed_in_paths(kind: ProviderKind, paths: &[std::path::PathBuf]) -> bool {
    paths.iter().any(|directory| provider_executable_names(kind).iter().any(|name| directory.join(name).is_file()))
}

fn provider_known_install_paths(kind: ProviderKind) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        let relative: &[&str] = match kind {
            ProviderKind::Ollama => &["Programs/Ollama/ollama.exe"],
            ProviderKind::LmStudio => &["Programs/LM Studio/LM Studio.exe", "LM Studio/LM Studio.exe"],
            ProviderKind::Jan => &["Programs/Jan/Jan.exe", "Jan/Jan.exe"],
            ProviderKind::Localai => &["Programs/LocalAI/local-ai.exe"],
            ProviderKind::Vllm => &["Programs/Python/Scripts/vllm.exe"],
            ProviderKind::Gpt4all => &["Programs/GPT4All/GPT4All.exe", "Programs/GPT4All/gpt4all.exe"],
        };
        for variable in ["LOCALAPPDATA", "PROGRAMFILES", "PROGRAMFILES(X86)"] {
            if let Some(root) = std::env::var_os(variable) {
                let root = std::path::PathBuf::from(root);
                paths.extend(relative.iter().map(|path| root.join(path)));
            }
        }
    }
    #[cfg(unix)]
    {
        let relative: &[&str] = match kind {
            ProviderKind::Ollama => &[".local/bin/ollama", "bin/ollama"],
            ProviderKind::LmStudio => &[".local/bin/lms", "Applications/LM Studio.AppImage", ".local/share/flatpak/exports/bin/com.lmstudio.LM-Studio"],
            ProviderKind::Jan => &[".local/bin/jan", "Applications/Jan.AppImage", ".local/share/flatpak/exports/bin/ai.elementlabs.jan"],
            ProviderKind::Localai => &[".local/bin/local-ai", "bin/local-ai"],
            ProviderKind::Vllm => &[".local/bin/vllm", "bin/vllm"],
            ProviderKind::Gpt4all => &[".local/bin/gpt4all", "Applications/GPT4All.AppImage"],
        };
        if let Some(home) = std::env::var_os("HOME") {
            let home = std::path::PathBuf::from(home);
            paths.extend(relative.iter().map(|path| home.join(path)));
        }
        if matches!(kind, ProviderKind::LmStudio | ProviderKind::Jan) {
            let flatpak = match kind { ProviderKind::LmStudio => "com.lmstudio.LM-Studio", _ => "ai.elementlabs.jan" };
            paths.push(std::path::PathBuf::from("/var/lib/flatpak/exports/bin").join(flatpak));
        }
    }
    paths
}

fn provider_installed(kind: ProviderKind) -> bool {
    let path_dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    provider_installed_in_paths(kind, &path_dirs) || provider_known_install_paths(kind).iter().any(|path| path.is_file())
}

/// Start a local Ollama server without a shell; never stop an existing server or pull models.
#[cfg(feature = "gui")]
pub(crate) fn start_ollama() -> Result<(), String> {
    let paths: Vec<std::path::PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    let exe = paths.iter().flat_map(|dir| provider_executable_names(ProviderKind::Ollama).iter().map(move |name| dir.join(name)))
        .chain(provider_known_install_paths(ProviderKind::Ollama))
        .find(|path| path.is_file()).ok_or("Ollama executable was not found")?;
    let mut command = std::process::Command::new(exe);
    command.arg("serve").env("OLLAMA_HOST", "127.0.0.1:11434").env("OLLAMA_NO_CLOUD", "1").env("OLLAMA_NOPRUNE", "1")
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; command.creation_flags(0x08000000); }
    let mut child = command.spawn().map_err(|error| format!("Could not start Ollama: {error}"))?;
    std::thread::spawn(move || { let _ = child.wait(); });
    Ok(())
}

/// Read Ollama's local manifest names without contacting or starting Ollama.
/// This keeps downloaded models visible when the provider app is closed.
#[cfg(any(feature = "gui", unix))]
fn discover_ollama_store(models_root: &std::path::Path) -> Vec<ExternalModel> {
    let manifests = models_root.join("manifests");
    if !manifests.is_dir() || crate::settings::is_reparse_point(&manifests) { return Vec::new(); }
    let mut pending = vec![(manifests.clone(), 0u8)];
    let mut found = Vec::new();
    let mut budget = 2048usize;
    while let Some((directory, depth)) = pending.pop() {
        if depth > 6 || budget == 0 || crate::settings::is_reparse_point(&directory) { continue; }
        let Ok(entries) = std::fs::read_dir(&directory) else { continue; };
        let mut entries = entries.filter_map(Result::ok).collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase());
        for entry in entries {
            if budget == 0 { break; }
            budget -= 1;
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue; };
            if kind.is_symlink() || crate::settings::is_reparse_point(&path) { continue; }
            if kind.is_dir() { pending.push((path, depth + 1)); continue; }
            if !kind.is_file() || found.len() >= MAX_MODELS || entry.metadata().map(|meta| meta.len() > 64 * 1024).unwrap_or(true) { continue; }
            let Ok(relative) = path.strip_prefix(&manifests) else { continue; };
            let parts = relative.components().filter_map(|part| part.as_os_str().to_str()).collect::<Vec<_>>();
            if parts.len() < 3 || parts[0] != "registry.ollama.ai" { continue; }
            let (namespace, repo, tag) = if parts.len() == 3 { (None, parts[1], parts[2]) }
                else { (Some(parts[1..parts.len()-2].join("/")), parts[parts.len()-2], parts[parts.len()-1]) };
            let name = match namespace.as_deref() { Some("library") | None => format!("{repo}:{tag}"), Some(namespace) => format!("{namespace}/{repo}:{tag}") };
            let bytes = std::fs::read(&path).ok().and_then(|data| serde_json::from_slice::<Value>(&data).ok())
                .and_then(|value| value.get("layers").and_then(Value::as_array).map(|layers| layers.iter().filter_map(|layer| layer.get("size").and_then(Value::as_u64)).sum()));
            if let Some(bytes) = bytes {
                if let Ok(name) = bounded_text(&name, MAX_MODEL_NAME, "Ollama model name") { found.push(ExternalModel { name, bytes: Some(bytes), owner: None, chat_capable: None }); }
            }
        }
    }
    found.sort_by(|left, right| left.name.cmp(&right.name));
    found.dedup_by(|left, right| left.name == right.name);
    found
}

fn ollama_models_root() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("OLLAMA_MODELS") { return Some(path.into()); }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(std::path::PathBuf::from(home).join(".ollama").join("models"))
}

/// Accept only the exact fixed loopback endpoint (with an optional final slash).
pub fn validate_endpoint(kind: ProviderKind, endpoint: &str) -> Result<(), String> {
    let candidate = endpoint.strip_suffix('/').unwrap_or(endpoint);
    if candidate == fixed_endpoint(kind) { Ok(()) }
    else { Err(format!("{} endpoint must be the fixed loopback address {}", provider_label(kind), fixed_endpoint(kind))) }
}

fn provider_label(kind: ProviderKind) -> &'static str {
    match kind { ProviderKind::Ollama => "Ollama", ProviderKind::LmStudio => "LM Studio", ProviderKind::Jan => "Jan", ProviderKind::Localai => "LocalAI", ProviderKind::Vllm => "vLLM", ProviderKind::Gpt4all => "GPT4All" }
}

fn bounded_text(value: &str, limit: usize, label: &str) -> Result<String, String> {
    if value.is_empty() || value.len() > limit || value.chars().any(char::is_control) {
        return Err(format!("{label} is empty, too large, or contains control characters"));
    }
    Ok(value.to_owned())
}

fn parse_bounded_json(body: &str) -> Result<Value, String> {
    if body.len() > MAX_MODEL_RESPONSE_BYTES { return Err("Provider response is too large".into()); }
    serde_json::from_str(body).map_err(|error| format!("Provider response is invalid JSON: {error}"))
}

#[derive(Deserialize)] struct OllamaTags { models: Vec<OllamaTag> }
#[derive(Deserialize)] struct OllamaTag { name: Option<String>, model: Option<String>, size: Option<u64>, capabilities: Option<Vec<String>> }

pub fn parse_ollama_tags(body: &str) -> Result<Vec<ExternalModel>, String> {
    let tags: OllamaTags = serde_json::from_value(parse_bounded_json(body)?).map_err(|error| format!("Ollama model list is invalid: {error}"))?;
    if tags.models.len() > MAX_MODELS { return Err("Ollama returned too many models".into()); }
    let mut models = Vec::with_capacity(tags.models.len());
    for tag in tags.models {
        let raw_name = tag.name.or(tag.model).ok_or("Ollama model has no name")?;
        let chat_capable = tag.capabilities.map(|capabilities| capabilities.iter().any(|capability| capability == "completion"));
        models.push(ExternalModel { name: bounded_text(&raw_name, MAX_MODEL_NAME, "Ollama model name")?, bytes: tag.size, owner: None, chat_capable });
    }
    models.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(models)
}

#[derive(Deserialize)] struct LmStudioModels { data: Vec<LmStudioModel> }
#[derive(Deserialize)] struct LmStudioModel { id: String, owned_by: Option<String> }

pub fn parse_lm_studio_models(body: &str) -> Result<Vec<ExternalModel>, String> {
    let response: LmStudioModels = serde_json::from_value(parse_bounded_json(body)?).map_err(|error| format!("LM Studio model list is invalid: {error}"))?;
    if response.data.len() > MAX_MODELS { return Err("LM Studio returned too many models".into()); }
    let mut models = response.data.into_iter().map(|model| Ok(ExternalModel {
        name: bounded_text(&model.id, MAX_MODEL_NAME, "LM Studio model name")?,
        bytes: None,
        owner: model.owned_by.map(|owner| bounded_text(&owner, MAX_MODEL_NAME, "LM Studio model owner")).transpose()?, chat_capable: None,
    })).collect::<Result<Vec<_>, String>>()?;
    models.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(models)
}

#[cfg(feature = "gui")]
pub(crate) fn local_client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(2)).timeout(std::time::Duration::from_secs(5))
        .build().map_err(|error| format!("Cannot create local provider client: {error}"))
}

#[cfg(feature = "gui")]
fn read_bounded_response(response: reqwest::blocking::Response) -> Result<String, String> {
    use std::io::Read;
    if !response.status().is_success() { return Err(format!("Provider returned HTTP {}", response.status())); }
    let mut bytes = Vec::new();
    response.take((MAX_MODEL_RESPONSE_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|error| format!("Cannot read provider response: {error}"))?;
    if bytes.len() > MAX_MODEL_RESPONSE_BYTES { return Err("Provider response is too large".into()); }
    String::from_utf8(bytes).map_err(|_| "Provider response is not UTF-8".into())
}

#[cfg(feature = "gui")]
pub fn detect_all() -> Vec<ProviderStatus> {
    std::thread::scope(|scope| {
        [ProviderKind::Ollama, ProviderKind::LmStudio, ProviderKind::Jan, ProviderKind::Localai, ProviderKind::Vllm, ProviderKind::Gpt4all]
            .into_iter().map(|kind| (kind, scope.spawn(move || detect(kind)))).collect::<Vec<_>>()
            .into_iter().map(|(kind, task)| task.join().unwrap_or_else(|_| {
                ProviderStatus { kind, endpoint: fixed_endpoint(kind).into(), installed: provider_installed(kind), reachable: false, models: Vec::new(), error: Some("Provider discovery worker failed".into()) }
            })).collect()
    })
}

#[cfg(feature = "gui")]
pub fn detect(kind: ProviderKind) -> ProviderStatus {
    detect_at(kind, fixed_endpoint(kind).to_owned())
}

#[cfg(feature = "gui")]
fn detect_at(kind: ProviderKind, endpoint: String) -> ProviderStatus {
    let offline_models = if matches!(kind, ProviderKind::Ollama) { ollama_models_root().map(|root| discover_ollama_store(&root)).unwrap_or_default() } else { Vec::new() };
    let installed = provider_installed(kind) || !offline_models.is_empty();
    let result = (|| -> Result<Vec<ExternalModel>, String> {
        let client = local_client()?;
        let url = match kind { ProviderKind::Ollama => format!("{endpoint}/api/tags"), _ => format!("{endpoint}/models") };
        let body = read_bounded_response(client.get(url).send().map_err(|error| format!("Cannot reach {}: {error}", provider_label(kind)))?)?;
        match kind { ProviderKind::Ollama => parse_ollama_tags(&body), _ => parse_lm_studio_models(&body) }
    })();
    match result {
        Ok(models) => ProviderStatus { kind, endpoint, installed, reachable: true, models, error: None },
        Err(error) => ProviderStatus { kind, endpoint, installed, reachable: false, models: offline_models, error: Some(error) },
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StreamEvent { Text(String), ToolCall { index: u64, name: String, arguments: String }, Finished { reason: String } }

fn parse_tool_arguments(value: &Value) -> Result<String, String> {
    let arguments = match value {
        Value::String(text) => {
            if text.len() > MAX_STREAM_EVENT_BYTES { return Err("Tool arguments are too large".into()); }
            serde_json::from_str::<Value>(text).map_err(|error| format!("Tool arguments are invalid JSON: {error}"))?
        },
        value => value.clone(),
    };
    let encoded = serde_json::to_string(&arguments).map_err(|error| format!("Tool arguments cannot be encoded: {error}"))?;
    if encoded.len() > MAX_STREAM_EVENT_BYTES { return Err("Tool arguments are too large".into()); }
    Ok(encoded)
}

fn parse_ollama_line(line: &[u8]) -> Result<Vec<StreamEvent>, String> {
    let value: Value = serde_json::from_slice(line).map_err(|error| format!("Ollama stream event is invalid JSON: {error}"))?;
    let object = value.as_object().ok_or("Ollama stream event is not an object")?;
    let mut events = Vec::new();
    let mut recognized = false;
    if let Some(error) = object.get("error").and_then(Value::as_str) {
        return Err(bounded_text(error, MAX_STREAM_EVENT_BYTES, "Ollama stream error")?);
    }
    if let Some(message) = object.get("message").and_then(Value::as_object) {
        if let Some(text) = message.get("content").and_then(Value::as_str) {
            if text.len() > MAX_STREAM_EVENT_BYTES { return Err("Ollama text chunk is too large".into()); }
            if !text.is_empty() { events.push(StreamEvent::Text(text.to_owned())); }
            recognized = true;
        }
        if let Some(tool_calls) = message.get("tool_calls").and_then(Value::as_array) {
            if tool_calls.len() > 16 { return Err("Ollama returned too many tool calls".into()); }
            for (position, call) in tool_calls.iter().enumerate() {
                let function = call.get("function").and_then(Value::as_object).ok_or("Ollama tool call has no function")?;
                let name = bounded_text(function.get("name").and_then(Value::as_str).ok_or("Ollama tool call has no name")?, MAX_TOOL_NAME, "Ollama tool name")?;
                let arguments = parse_tool_arguments(function.get("arguments").ok_or("Ollama tool call has no arguments")?)?;
                events.push(StreamEvent::ToolCall { index: position as u64, name, arguments });
            }
            recognized = true;
        }
    }
    if object.get("done").and_then(Value::as_bool) == Some(true) {
        let reason = object.get("done_reason").and_then(Value::as_str).unwrap_or("done");
        events.push(StreamEvent::Finished { reason: bounded_text(reason, 64, "Ollama finish reason")? });
        recognized = true;
    }
    if recognized { Ok(events) } else { Err("Ollama stream event has no supported fields".into()) }
}

#[derive(Default)]
pub struct OllamaStreamDecoder { pending: Vec<u8>, saw_done: bool }
impl OllamaStreamDecoder {
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<StreamEvent>, String> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            if end > MAX_STREAM_LINE { return Err("Ollama stream line is too large".into()); }
            let mut line: Vec<u8> = self.pending.drain(..=end).collect(); line.pop();
            if line.last() == Some(&b'\r') { line.pop(); }
            if line.is_empty() { continue; }
            let line_events = parse_ollama_line(&line)?;
            if line_events.iter().any(|event| matches!(event, StreamEvent::Finished { .. })) { self.saw_done = true; }
            events.extend(line_events);
        }
        if self.pending.len() > MAX_STREAM_LINE { return Err("Ollama stream line is too large".into()); }
        Ok(events)
    }
    pub fn finish(&mut self) -> Result<Vec<StreamEvent>, String> {
        if !self.pending.is_empty() { return Err("Ollama stream ended with an incomplete line".into()); }
        if !self.saw_done { return Err("Ollama stream ended before done=true".into()); }
        Ok(Vec::new())
    }
}

fn parse_openai_event(data: &str) -> Result<Vec<StreamEvent>, String> {
    let value: Value = serde_json::from_str(data).map_err(|error| format!("OpenAI stream event is invalid JSON: {error}"))?;
    let choices = value.get("choices").and_then(Value::as_array).ok_or("OpenAI stream event has no choices")?;
    let mut events = Vec::new();
    for choice in choices {
        if let Some(text) = choice.pointer("/delta/content").and_then(Value::as_str) {
            if text.len() > MAX_STREAM_EVENT_BYTES { return Err("OpenAI text chunk is too large".into()); }
            if !text.is_empty() { events.push(StreamEvent::Text(text.to_owned())); }
        }
        if let Some(tool_calls) = choice.pointer("/delta/tool_calls").and_then(Value::as_array) {
            if tool_calls.len() > 16 { return Err("OpenAI returned too many tool calls".into()); }
            for call in tool_calls {
                let index = call.get("index").and_then(Value::as_u64).ok_or("OpenAI tool call has no index")?;
                if index > 15 { return Err("OpenAI tool call index is too large".into()); }
                let function = call.get("function").and_then(Value::as_object).ok_or("OpenAI tool call has no function")?;
                let name = function.get("name").and_then(Value::as_str).map(|name| bounded_text(name, MAX_TOOL_NAME, "OpenAI tool name")).transpose()?.unwrap_or_default();
                let arguments = function.get("arguments").and_then(Value::as_str).unwrap_or("");
                if arguments.len() > MAX_STREAM_EVENT_BYTES { return Err("OpenAI tool arguments are too large".into()); }
                events.push(StreamEvent::ToolCall { index, name, arguments: arguments.to_owned() });
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            if !matches!(reason, "stop" | "tool_calls" | "length") { return Err(format!("OpenAI stream ended unexpectedly: {reason}")); }
            events.push(StreamEvent::Finished { reason: reason.to_owned() });
        }
    }
    Ok(events)
}

#[derive(Default)]
pub struct OpenAiSseDecoder { pending: Vec<u8>, data: Vec<String>, data_bytes: usize, saw_done: bool, saw_finished: bool }
impl OpenAiSseDecoder {
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<StreamEvent>, String> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            if end > MAX_STREAM_LINE { return Err("OpenAI stream line is too large".into()); }
            let mut line: Vec<u8> = self.pending.drain(..=end).collect(); line.pop();
            if line.last() == Some(&b'\r') { line.pop(); }
            if line.is_empty() {
                if !self.data.is_empty() {
                    let data = self.data.join("\n"); self.data.clear(); self.data_bytes = 0;
                    if data == "[DONE]" { self.saw_done = true; } else {
                        let parsed = parse_openai_event(&data)?;
                        if parsed.iter().any(|event| matches!(event, StreamEvent::Finished { .. })) { self.saw_finished = true; }
                        events.extend(parsed);
                    }
                }
            } else if let Some(mut value) = line.strip_prefix(b"data:") {
                if value.first() == Some(&b' ') { value = &value[1..]; }
                self.data_bytes = self.data_bytes.saturating_add(value.len());
                if self.data_bytes > MAX_STREAM_EVENT_BYTES { return Err("OpenAI stream event is too large".into()); }
                self.data.push(std::str::from_utf8(value).map_err(|_| "OpenAI stream is not UTF-8")?.to_owned());
            }
        }
        if self.pending.len() > MAX_STREAM_LINE { return Err("OpenAI stream line is too large".into()); }
        Ok(events)
    }
    pub fn finish(&mut self) -> Result<Vec<StreamEvent>, String> {
        if !self.pending.is_empty() || !self.data.is_empty() { return Err("OpenAI stream ended with an incomplete event".into()); }
        if !self.saw_done && !self.saw_finished { return Err("OpenAI stream ended before completion".into()); }
        Ok(Vec::new())
    }
}

#[derive(Default)]
pub struct AnthropicSseDecoder { pending: Vec<u8>, data: Vec<String>, data_bytes: usize, saw_stop: bool }
impl AnthropicSseDecoder {
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<StreamEvent>, String> {
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            if end > MAX_STREAM_LINE { return Err("Anthropic stream line is too large".into()); }
            let mut line: Vec<u8> = self.pending.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') { line.pop(); }
            if line.is_empty() {
                if !self.data.is_empty() {
                    let data = self.data.join("\n");
                    self.data.clear();
                    self.data_bytes = 0;
                    if let Ok(value) = serde_json::from_str::<Value>(&data) {
                        match value.get("type").and_then(Value::as_str) {
                            Some("content_block_delta") => {
                                if let Some(text) = value.pointer("/delta/text").and_then(Value::as_str) {
                                    if !text.is_empty() { events.push(StreamEvent::Text(text.to_owned())); }
                                }
                            }
                            Some("message_stop") => {
                                self.saw_stop = true;
                                events.push(StreamEvent::Finished { reason: "stop".to_owned() });
                            }
                            Some("error") => {
                                let msg = value.pointer("/error/message").and_then(Value::as_str).unwrap_or("Anthropic stream error");
                                return Err(msg.to_owned());
                            }
                            _ => {}
                        }
                    }
                }
            } else if let Some(mut value) = line.strip_prefix(b"data:") {
                if value.first() == Some(&b' ') { value = &value[1..]; }
                self.data_bytes = self.data_bytes.saturating_add(value.len());
                if self.data_bytes > MAX_STREAM_EVENT_BYTES { return Err("Anthropic stream event is too large".into()); }
                self.data.push(std::str::from_utf8(value).map_err(|_| "Anthropic stream is not UTF-8")?.to_owned());
            }
        }
        Ok(events)
    }
    pub fn finish(&mut self) -> Result<Vec<StreamEvent>, String> {
        if !self.saw_stop { return Err("Anthropic stream ended before message_stop".into()); }
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    #[test]
    fn every_external_provider_has_installed_app_detection() {
        let directory = std::env::temp_dir().join(format!("mapio-provider-detection-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        for kind in [ProviderKind::Ollama, ProviderKind::LmStudio, ProviderKind::Jan, ProviderKind::Localai, ProviderKind::Vllm, ProviderKind::Gpt4all] {
            let executable = directory.join(provider_executable_names(kind)[0]);
            std::fs::write(&executable, b"fixture marker, never executed").unwrap();
            assert!(provider_installed_in_paths(kind, std::slice::from_ref(&directory)), "{:?}", kind);
            std::fs::remove_file(executable).unwrap();
        }
        std::fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn fixed_endpoints_accept_only_loopback_defaults() {
        assert!(validate_endpoint(ProviderKind::Ollama, "http://127.0.0.1:11434").is_ok());
        assert!(validate_endpoint(ProviderKind::LmStudio, "http://127.0.0.1:1234/v1").is_ok());
        assert!(validate_endpoint(ProviderKind::Ollama, "http://localhost:11434").is_err());
        assert!(validate_endpoint(ProviderKind::Ollama, "http://192.168.1.10:11434").is_err());
        for id in ["ollama", "lm_studio", "jan", "localai", "vllm", "gpt4all"] { assert!(from_id(id).is_some()); }
        assert_eq!(fixed_endpoint(ProviderKind::Jan), "http://127.0.0.1:1337/v1");
        assert_eq!(fixed_endpoint(ProviderKind::Localai), "http://127.0.0.1:8080/v1");
        assert_eq!(fixed_endpoint(ProviderKind::Vllm), "http://127.0.0.1:8000/v1");
        assert_eq!(fixed_endpoint(ProviderKind::Gpt4all), "http://127.0.0.1:4891/v1");
    }
    #[test]
    fn bounded_model_parsers_accept_fixtures() {
        let ollama = parse_ollama_tags(r#"{"models":[{"name":"qwen3:8b","size":1234},{"name":"llama3.2:3b"}]}"#).unwrap();
        assert_eq!(ollama.len(), 2); assert_eq!(ollama[0].name, "llama3.2:3b"); assert_eq!(ollama[1].bytes, Some(1234));
        let lm = parse_lm_studio_models(r#"{"data":[{"id":"qwen/qwen3-8b","owned_by":"local"}]}"#).unwrap();
        assert_eq!(lm[0].name, "qwen/qwen3-8b"); assert_eq!(lm[0].owner.as_deref(), Some("local"));
    }
    #[test]
    fn ollama_model_capabilities_distinguish_embedding_from_chat() {
        let models = parse_ollama_tags(r#"{"models":[{"name":"embed","capabilities":["embedding"]},{"name":"chat","capabilities":["completion","tools"]},{"name":"older"}]}"#).unwrap();
        let by_name = |name: &str| serde_json::to_value(models.iter().find(|m| m.name == name).unwrap()).unwrap();
        assert_eq!(by_name("embed")["chat_capable"], false);
        assert_eq!(by_name("chat")["chat_capable"], true);
        assert!(by_name("older")["chat_capable"].is_null());
    }
    #[test]
    #[cfg(any(feature = "gui", unix))]
    fn ollama_models_are_discovered_from_local_manifests_without_a_server() {
        let root = std::env::temp_dir().join(format!("mapio-ollama-store-{}", std::process::id()));
        let library = root.join("manifests/registry.ollama.ai/library/qwen3.8");
        let namespace = root.join("manifests/registry.ollama.ai/huihui_ai/Qwen3.8-abliterated");
        std::fs::create_dir_all(&library).unwrap(); std::fs::create_dir_all(&namespace).unwrap();
        let manifest = r#"{"layers":[{"size":1200},{"size":34}]}"#;
        std::fs::write(library.join("27b"), manifest).unwrap();
        std::fs::write(namespace.join("latest"), manifest).unwrap();
        let models = discover_ollama_store(&root);
        assert_eq!(models.iter().map(|model| model.name.as_str()).collect::<Vec<_>>(), ["huihui_ai/Qwen3.8-abliterated:latest", "qwen3.8:27b"]);
        assert_eq!(models[0].bytes, Some(1234));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn ollama_ndjson_handles_text_tool_and_done_events() {
        let mut decoder = OllamaStreamDecoder::default();
        let fixture = br#"{"message":{"content":"hel"}}
{"message":{"content":"lo","tool_calls":[{"function":{"name":"mapio_action","arguments":{"version":1}}}]}}
{"done":true}
"#;
        let split = fixture.len() / 2;
        let mut events = decoder.feed(&fixture[..split]).unwrap();
        events.extend(decoder.feed(&fixture[split..]).unwrap());
        events.extend(decoder.finish().unwrap());
        assert!(events.iter().any(|event| matches!(event, StreamEvent::Text(text) if text == "hel")));
        assert!(events.iter().any(|event| matches!(event, StreamEvent::Text(text) if text == "lo")));
        assert!(events.iter().any(|event| matches!(event, StreamEvent::ToolCall { name, arguments, .. } if name == "mapio_action" && arguments == r#"{"version":1}"#)));
        assert!(events.iter().any(|event| matches!(event, StreamEvent::Finished { .. })));
    }
    #[test]
    fn openai_sse_handles_tool_arguments_and_done() {
        let mut decoder = OpenAiSseDecoder::default();
        let first = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
        let split = first.len() / 2;
        let mut events = decoder.feed(&first[..split]).unwrap();
        events.extend(decoder.feed(&first[split..]).unwrap());
        events.extend(decoder.feed(b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"mapio_action\",\"arguments\":\"{\\\"version\\\":1}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n").unwrap()); events.extend(decoder.finish().unwrap());
        assert!(events.iter().any(|event| matches!(event, StreamEvent::Text(text) if text == "hi")));
        assert!(events.iter().any(|event| matches!(event, StreamEvent::ToolCall { name, .. } if name == "mapio_action")));
        assert!(events.iter().any(|event| matches!(event, StreamEvent::Finished { reason } if reason == "tool_calls")));
    }
    #[test]
    fn decoders_reject_unterminated_or_oversized_input() {
        let mut ndjson = OllamaStreamDecoder::default(); ndjson.feed(br#"{"done":true}"#).unwrap(); assert!(ndjson.finish().is_err());
        let mut sse = OpenAiSseDecoder::default(); assert!(sse.feed(&vec![b'x'; MAX_STREAM_LINE + 1]).is_err());
    }

    #[cfg(feature = "gui")]
    #[test]
    #[ignore = "requires an explicitly started local Ollama server and model; never starts a provider"]
    fn live_ollama_discovers_model_and_streams_a_grounded_reply() {
        assert_eq!(std::env::var("MAPIO_RUN_OLLAMA_EVAL").as_deref(), Ok("1"), "set MAPIO_RUN_OLLAMA_EVAL=1 to opt in");
        let model = std::env::var("MAPIO_OLLAMA_MODEL").expect("MAPIO_OLLAMA_MODEL");
        let endpoint = std::env::var("MAPIO_OLLAMA_TEST_ENDPOINT").unwrap_or_else(|_| fixed_endpoint(ProviderKind::Ollama).to_owned());
        let parsed = reqwest::Url::parse(&endpoint).expect("Ollama test endpoint must be a URL");
        assert_eq!(parsed.scheme(), "http");
        assert_eq!(parsed.host_str(), Some("127.0.0.1"), "Ollama test endpoint must be loopback");
        assert!(parsed.port().is_some());
        assert!(parsed.username().is_empty() && parsed.password().is_none());
        let endpoint = format!("http://127.0.0.1:{}", parsed.port().unwrap());
        let status = detect_at(ProviderKind::Ollama, endpoint.clone());
        assert!(status.reachable, "Ollama discovery failed: {:?}", status.error);
        assert!(status.models.iter().any(|candidate| candidate.name == model), "Ollama did not list selected model {model:?}");

        let client = reqwest::blocking::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(2)).timeout(std::time::Duration::from_secs(300))
            .build().expect("local provider chat client");
        let mut body = crate::assistant_engine::request_body("Synthetic benchmark fixture. No target or result is selected.", "Reply with only the word READY.");
        body["model"] = model.into();
        body.as_object_mut().unwrap().remove("chat_template_kwargs");
        body.as_object_mut().unwrap().remove("max_tokens");
        body["think"] = false.into();
        body["options"] = serde_json::json!({"num_predict":24});
        let mut response = client.post(format!("{endpoint}/api/chat"))
            .json(&body).send().expect("Ollama chat request").error_for_status().expect("Ollama chat status");
        let mut decoder = OllamaStreamDecoder::default();
        let mut output = String::new();
        let mut buffer = [0u8; 8192];
        loop {
            let read = response.read(&mut buffer).expect("read Ollama chat stream");
            if read == 0 { break; }
            for event in decoder.feed(&buffer[..read]).expect("decode Ollama chat stream") {
                match event {
                    StreamEvent::Text(text) => output.push_str(&text),
                    StreamEvent::ToolCall { .. } => panic!("simple grounded reply unexpectedly requested an action"),
                    StreamEvent::Finished { .. } => {}
                }
            }
        }
        decoder.finish().expect("Ollama completion marker");
        assert!(output.to_lowercase().contains("ready"), "unexpected Ollama reply: {output:?}");
    }
}

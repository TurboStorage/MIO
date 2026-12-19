//! Read-only Windows settings that change SSD results (driver, TRIM, power, antivirus ...).
//! Runs one PowerShell script (tuning.ps1) with no window. The script only reads: it returns its finished rows for the
//! older checks and the raw text for the newer ones, and this module turns that text into rows. Nothing is ever changed.

use base64::Engine;
use serde::Serialize;
use serde_json::Value;

const SCRIPT: &str = include_str!("tuning.ps1");

/// One card on the Tuning page. Field names match linux_tuning::TuningItem, which the page reads for both systems.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub group: String,
    pub title: String,
    pub value: String,
    pub status: &'static str,
    pub why: String,
    pub read: String,
    pub set: String,
}

/// Power plan GUIDs that are fixed across Windows versions (powercfg /list). The name in the output is localized, so
/// the rating uses the GUID only.
const HIGH_PERFORMANCE: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
const ULTIMATE_PERFORMANCE: &str = "e9a42b02-d5df-448d-aa00-03f14749eb61";
const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
const POWER_SAVER: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";

/// Finds the first GUID-shaped token (8-4-4-4-12 hex) in the text, in any language.
fn find_guid(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_hexdigit() || c == '-')).find(|t| {
        let parts: Vec<&str> = t.split('-').collect();
        parts.len() == 5 && [8, 4, 4, 4, 12].iter().zip(&parts).all(|(n, p)| p.len() == *n)
    }).map(|t| t.to_ascii_lowercase())
}

/// `powercfg /getactivescheme` output: the GUID, and the name in parentheses at the end (English Windows).
/// Returns (guid, name); the name is empty when the output has no parentheses.
pub fn parse_power_scheme(text: &str) -> Option<(String, String)> {
    let guid = find_guid(text)?;
    let name = text.find('(').and_then(|open| text[open + 1..].find(')').map(|close| text[open + 1..open + 1 + close].trim().to_string())).unwrap_or_default();
    Some((guid, name))
}

/// High performance and Ultimate Performance keep the CPU and the PCIe link awake. Balanced and Power saver let them idle.
pub fn rate_power_scheme(guid: &str) -> &'static str {
    match guid {
        HIGH_PERFORMANCE | ULTIMATE_PERFORMANCE => "ok",
        BALANCED | POWER_SAVER => "note",
        _ => "info",
    }
}

/// `powercfg /query SCHEME_CURRENT SUB_PCIEXPRESS ASPM`: the AC index is a hex value, 0 off, 1 moderate, 2 maximum.
pub fn parse_aspm_ac(text: &str) -> Option<u32> {
    let rest = text.split("Current AC Power Setting Index:").nth(1)?;
    let hex = rest.trim_start().strip_prefix("0x")?;
    let digits: String = hex.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    u32::from_str_radix(&digits, 16).ok()
}

/// What `fsutil bypassio state X:` says. `driver` and `reason` name the filter that vetoed the fast path, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct BypassState {
    pub supported: bool,
    pub driver: Option<String>,
    pub reason: Option<String>,
}

/// The text is read line by line, and a `|` also ends a line, so both the multi-line and the one-line forms parse.
/// The "not currently supported" wording is checked first because it contains "currently supported".
pub fn parse_bypassio(text: &str) -> Option<BypassState> {
    let lower = text.to_ascii_lowercase();
    let supported = if lower.contains("partially supported") || lower.contains("not currently supported") || lower.contains("not supported") {
        false
    } else if lower.contains("currently supported") {
        true
    } else {
        return None;
    };
    let lines: Vec<&str> = text.split(['\n', '|']).map(str::trim).filter(|l| !l.is_empty()).collect();
    let field = |name: &str| lines.iter().find_map(|l| l.strip_prefix(name)).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    // Without a Reason label, the lines under the status line say why (a VHD names the disabled stack that way).
    let reason = field("Reason:").or_else(|| (!supported && lines.len() > 1).then(|| lines[1..].join("; ")));
    Some(BypassState { supported, driver: field("Driver:"), reason })
}

/// Shown when a check could not be read: the card says Unknown and gives the reason, never an error for the page.
fn unknown(id: &str, group: &str, title: &str, reason: &str, read: &str, why: &str) -> Row {
    Row {
        id: id.into(), group: group.into(), title: title.into(), value: format!("Unknown: {reason}"), status: "unknown",
        why: why.into(), read: read.into(), set: String::new(),
    }
}

/// The raw text of one check, or the reason it could not be read. `None` means the script did not collect it.
fn section<'a>(raw: &'a Value, key: &str) -> Result<&'a Value, String> {
    let v = raw.get(key).ok_or_else(|| "not collected".to_string())?;
    match v.get("error").and_then(Value::as_str) {
        Some(e) if !e.is_empty() => Err(e.to_string()),
        _ => Ok(v),
    }
}

fn text_of(v: &Value) -> String {
    v.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string()
}

fn power_plan_row(raw: &Value) -> Row {
    const ID: &str = "power-plan";
    const GROUP: &str = "Power";
    const READ: &str = "powercfg /getactivescheme";
    const WHY: &str = "Balanced plans let CPU cores and the PCIe link idle deeper, which adds wake-up delay to the first request after a pause. It shows up as higher queue-depth-1 latency.";
    let parsed = section(raw, "power_scheme").map(text_of).and_then(|t| parse_power_scheme(&t).ok_or_else(|| "the power plan output has no GUID".to_string()));
    match parsed {
        Ok((guid, name)) => {
            let shown = if name.is_empty() { guid.clone() } else { format!("{name} ({guid})") };
            let set = if rate_power_scheme(&guid) == "ok" { String::new() } else { format!("powercfg /setactive {HIGH_PERFORMANCE}   (High performance; costs power and heat)") };
            Row { id: ID.into(), group: GROUP.into(), title: "Active power plan".into(), value: shown, status: rate_power_scheme(&guid), why: WHY.into(), read: READ.into(), set }
        }
        Err(reason) => unknown(ID, GROUP, "Active power plan", &reason, READ, WHY),
    }
}

fn aspm_row(raw: &Value) -> Row {
    const ID: &str = "aspm";
    const GROUP: &str = "Power";
    const READ: &str = "powercfg /query SCHEME_CURRENT SUB_PCIEXPRESS ASPM";
    const WHY: &str = "Link power saving puts the PCIe link to sleep between requests. Turning it off removes that wake-up latency (no measured Windows number found; Tom's Hardware turns drive power states off for its Linux tests).";
    match section(raw, "aspm").map(text_of).and_then(|t| parse_aspm_ac(&t).ok_or_else(|| "no AC index in the output".to_string())) {
        Ok(index) => {
            let (value, status) = match index {
                0 => ("Off (plugged in)", "ok"),
                1 => ("Moderate power savings (plugged in)", "note"),
                2 => ("Maximum power savings (plugged in)", "note"),
                _ => ("Unknown AC setting", "unknown"),
            };
            let set = if index == 0 { String::new() } else { "powercfg /setacvalueindex SCHEME_CURRENT SUB_PCIEXPRESS ASPM 0 ; powercfg /setactive SCHEME_CURRENT   (admin)".into() };
            Row { id: ID.into(), group: GROUP.into(), title: "PCIe link state power management".into(), value: value.into(), status, why: WHY.into(), read: READ.into(), set }
        }
        Err(reason) => unknown(ID, GROUP, "PCIe link state power management", &reason, READ, WHY),
    }
}

fn disk_name(d: &Value) -> String {
    d.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or("Disk").trim().to_string()
}

/// One card per NVMe or SSD disk. The device cache comes from Get-StorageAdvancedProperty; the raw flush value is shown
/// as read, because its meaning is not verified here (see tuning.ps1).
fn write_cache_rows(raw: &Value) -> Vec<Row> {
    let read = "Get-PhysicalDisk | Get-StorageAdvancedProperty (IsDeviceCacheEnabled, IsPowerProtected)";
    let why = "The drive's own write cache makes small writes look faster. Turning off Windows' buffer flushing makes sync-heavy results look faster and risks data on power loss unless the drive has power-loss protection.";
    let set = "Device Manager > Disk drives > the disk > Properties > Policies (only change this on a drive with power-loss protection)";
    let disks = match raw.get("disks").and_then(Value::as_array) {
        Some(d) => d,
        None => return vec![unknown("write-cache", "Storage stack", "Write cache", "not collected", read, why)],
    };
    if disks.is_empty() {
        return vec![unknown("write-cache", "Storage stack", "Write cache", "no NVMe or SSD disk reported", read, why)];
    }
    disks.iter().map(|d| {
        let id = format!("write-cache.{}", d.get("index").and_then(Value::as_i64).unwrap_or(-1));
        let title = format!("Write cache: {}", disk_name(d));
        if let Some(e) = d.get("error").and_then(Value::as_str).filter(|e| !e.is_empty()) {
            return unknown(&id, "Storage stack", &title, e, read, why);
        }
        let cache = d.get("cache").and_then(Value::as_bool);
        let plp = match d.get("plp").and_then(Value::as_bool) { Some(true) => "yes", Some(false) => "no", None => "not reported" };
        let flush = match d.get("flush_raw") {
            Some(v) if v.as_i64().is_some() => format!("registry value {} (meaning not verified)", v.as_i64().unwrap_or_default()),
            Some(v) if v.as_str() == Some("not set") => "not set (Windows default)".into(),
            _ => "not read".into(),
        };
        let value = format!(
            "Device cache: {}\nPower-loss protection: {plp}\nFlush setting: {flush}",
            match cache { Some(true) => "on", Some(false) => "off", None => "not reported" }
        );
        match cache {
            Some(on) => Row { id, group: "Storage stack".into(), title, value, status: if on { "ok" } else { "note" }, why: why.into(), read: read.into(), set: set.into() },
            None => Row { id, group: "Storage stack".into(), title, value: format!("Unknown: Windows did not report the cache state\n{value}"), status: "unknown", why: why.into(), read: read.into(), set: String::new() },
        }
    }).collect()
}

/// One card for all volumes: BypassIO is on or off for each, and an off volume names the filter that vetoed it.
fn bypassio_rows(raw: &Value) -> Vec<Row> {
    const ID: &str = "bypassio";
    const GROUP: &str = "File system";
    const TITLE: &str = "BypassIO by volume";
    let read = "fsutil bypassio state <letter> (for each volume)";
    let why = "BypassIO lets reads skip filter drivers. A filter that does not support it (antivirus, backup, encryption) keeps every read on the slow path, which lowers DirectStorage and large-read results.";
    let entries = match raw.get("bypassio").and_then(Value::as_array) {
        Some(e) if !e.is_empty() => e,
        Some(_) => return vec![unknown(ID, GROUP, TITLE, "no fixed volume with a drive letter", read, why)],
        None => return vec![unknown(ID, GROUP, TITLE, "not collected", read, why)],
    };
    let mut lines = Vec::new();
    let (mut any_off, mut any_unknown) = (false, false);
    for e in entries {
        let letter = e.get("letter").and_then(Value::as_str).unwrap_or("?:");
        let parsed = match e.get("error").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(err) => Err(err.to_string()),
            None => {
                let text = text_of(e);
                parse_bypassio(&text).ok_or_else(|| match text.lines().next().map(str::trim).filter(|l| !l.is_empty()) {
                    Some(first) => first.to_string(),
                    None => "the output does not say whether BypassIO is supported".to_string(),
                })
            }
        };
        match parsed {
            Ok(s) if s.supported => lines.push(format!("{letter} on")),
            Ok(s) => {
                any_off = true;
                let driver = s.driver.unwrap_or_else(|| "not named".into());
                let reason = s.reason.unwrap_or_else(|| "not given".into());
                lines.push(format!("{letter} off. Vetoed by: {driver}. Reason: {reason}"));
            }
            Err(reason) => {
                any_unknown = true;
                lines.push(format!("Unknown: {letter} {reason}"));
            }
        }
    }
    let status = if any_off { "note" } else if any_unknown { "unknown" } else { "ok" };
    vec![Row { id: ID.into(), group: GROUP.into(), title: TITLE.into(), value: lines.join("\n"), status, why: why.into(), read: read.into(), set: String::new() }]
}

/// The indexer service, and one indexing card that lists each volume. A drive that is indexed while the service runs
/// gets indexed during a run, which is a note.
fn search_rows(raw: &Value) -> Vec<Row> {
    let why_service = "Windows Search indexes files in the background. Indexing reads and writes during a run, so results on an indexed drive can dip.";
    let why_index = "An indexed drive is scanned by the indexer while the test runs. Exclude the test folder or turn indexing off for that drive.";
    let read_service = "Get-Service WSearch";
    let read_index = "Get-CimInstance Win32_Volume (IndexingEnabled)";
    let search = match section(raw, "search") {
        Ok(s) => s,
        Err(reason) => {
            return vec![
                unknown("search-service", "Background work", "Windows Search service", &reason, read_service, why_service),
                unknown("search-index", "Background work", "Search indexing by volume", &reason, read_index, why_index),
            ];
        }
    };
    let state = search.get("service").and_then(Value::as_str).unwrap_or("").to_string();
    let start = search.get("start").and_then(Value::as_str).unwrap_or("").to_string();
    let running = state.eq_ignore_ascii_case("Running");
    let service = if state.is_empty() {
        unknown("search-service", "Background work", "Windows Search service", "the service state was not reported", read_service, why_service)
    } else {
        Row {
            id: "search-service".into(), group: "Background work".into(), title: "Windows Search service".into(),
            value: format!("{state}{}", if start.is_empty() { String::new() } else { format!(", startup {start}") }),
            status: if running { "note" } else { "ok" }, why: why_service.into(), read: read_service.into(),
            set: "services.msc > Windows Search > Startup type (text only; MapIO does not change services)".into(),
        }
    };
    let volumes = search.get("volumes").and_then(Value::as_array).cloned().unwrap_or_default();
    let index = if volumes.is_empty() {
        unknown("search-index", "Background work", "Search indexing by volume", "no volume was reported", read_index, why_index)
    } else {
        let mut lines = Vec::new();
        let (mut any_indexed, mut any_unknown) = (false, false);
        for v in &volumes {
            let letter = v.get("letter").and_then(Value::as_str).unwrap_or("?:");
            match v.get("indexed").and_then(Value::as_bool) {
                Some(true) => { any_indexed = true; lines.push(format!("{letter} indexed")); }
                Some(false) => lines.push(format!("{letter} not indexed")),
                None => { any_unknown = true; lines.push(format!("Unknown: {letter} flag not reported")); }
            }
        }
        let status = if any_indexed && running { "note" } else if any_unknown && !any_indexed { "unknown" } else { "ok" };
        Row {
            id: "search-index".into(), group: "Background work".into(), title: "Search indexing by volume".into(), value: lines.join("\n"), status,
            why: why_index.into(), read: read_index.into(),
            set: "Drive Properties > General > Index this drive for faster searching (text only)".into(),
        }
    };
    vec![service, index]
}

fn defrag_row(raw: &Value) -> Row {
    const ID: &str = "optimize-drives";
    const GROUP: &str = "Background work";
    const READ: &str = "Get-ScheduledTask -TaskPath '\\Microsoft\\Windows\\Defrag\\' -TaskName ScheduledDefrag";
    const WHY: &str = "Scheduled Optimize Drives runs on a timer and can write a lot to the drive. On an SSD it retrims rather than defragments, but a run that starts during a test skews it.";
    let set = "Task Scheduler > Microsoft > Windows > Defrag > ScheduledDefrag > Disable (text only)";
    match section(raw, "defrag").map(text_of) {
        Ok(state) if state.is_empty() => unknown(ID, GROUP, "Scheduled Optimize Drives", "the task state was not reported", READ, WHY),
        Ok(state) => {
            let disabled = state.eq_ignore_ascii_case("Disabled");
            Row { id: ID.into(), group: GROUP.into(), title: "Scheduled Optimize Drives".into(), value: if disabled { "Disabled".into() } else { format!("Enabled ({state})") }, status: if disabled { "ok" } else { "note" }, why: WHY.into(), read: READ.into(), set: if disabled { String::new() } else { set.into() } }
        }
        Err(reason) => unknown(ID, GROUP, "Scheduled Optimize Drives", &reason, READ, WHY),
    }
}

fn storage_sense_row(raw: &Value) -> Row {
    const ID: &str = "storage-sense";
    const GROUP: &str = "Background work";
    const READ: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\StorageSense\\Parameters\\StoragePolicy, value 01";
    const WHY: &str = "Storage Sense deletes temporary files and can empty the Recycle Bin on its own schedule. A cleanup that starts during a run adds writes and deletes to the drive.";
    let set = "Settings > System > Storage > Storage Sense (text only)";
    match section(raw, "storage_sense") {
        Ok(v) => match v.get("value").and_then(Value::as_i64) {
            Some(1) => Row { id: ID.into(), group: GROUP.into(), title: "Storage Sense".into(), value: "On".into(), status: "note", why: WHY.into(), read: READ.into(), set: set.into() },
            Some(0) => Row { id: ID.into(), group: GROUP.into(), title: "Storage Sense".into(), value: "Off".into(), status: "ok", why: WHY.into(), read: READ.into(), set: String::new() },
            _ => Row { id: ID.into(), group: GROUP.into(), title: "Storage Sense".into(), value: "Not set in the registry (Windows default)".into(), status: "info", why: WHY.into(), read: READ.into(), set: String::new() },
        },
        Err(reason) => unknown(ID, GROUP, "Storage Sense", &reason, READ, WHY),
    }
}

/// Rows for the checks that the script collects as raw text. A check the script could not collect, or that failed,
/// becomes an Unknown row with its reason; nothing here can fail the page.
pub fn new_rows(raw: &Value) -> Vec<Row> {
    let mut rows = vec![power_plan_row(raw), aspm_row(raw)];
    rows.extend(write_cache_rows(raw));
    rows.extend(bypassio_rows(raw));
    rows.extend(search_rows(raw));
    rows.push(defrag_row(raw));
    rows.push(storage_sense_row(raw));
    rows
}

pub fn report() -> Result<Value, String> {
    let utf16: Vec<u8> = SCRIPT.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let enc = base64::engine::general_purpose::STANDARD.encode(utf16);
    let out = crate::winapi::output_within(
        crate::winapi::powershell().args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &enc]),
        std::time::Duration::from_secs(120),
    )
    .ok_or_else(|| "PowerShell could not run the settings check, or it did not finish within 2 minutes.".to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let start = text.find('{').ok_or_else(|| "The settings check returned nothing.".to_string())?;
    let parsed: Value = serde_json::from_str(&text[start..]).map_err(|e| format!("Could not read the settings check: {e}"))?;
    let mut items: Vec<Value> = parsed.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let raw = parsed.get("raw").cloned().unwrap_or(Value::Null);
    for row in new_rows(&raw) {
        items.push(serde_json::to_value(row).map_err(|e| format!("Could not serialize a settings row: {e}"))?);
    }
    Ok(Value::Array(items))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Synthetic example of a complete raw payload as tuning.ps1 returns it (two NVMe disks).
    fn fixture() -> Value {
        json!({
            "power_scheme": { "text": "Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)", "error": null },
            "aspm": { "text": "Subgroup GUID: 501a4d13-42af-4429-9fd1-a8218c268e20  (PCI Express)\r\n    Current AC Power Setting Index: 0x00000001", "error": null },
            "disks": [
                { "index": 0, "name": "Example NVMe SSD A", "cache": true, "plp": false, "flush_raw": null, "error": null },
                { "index": 1, "name": "Example NVMe SSD B", "cache": null, "plp": null, "flush_raw": null, "error": "Windows did not report" }
            ],
            "bypassio": [
                { "letter": "C:", "text": "BypassIo on \"C:\\\" is currently supported\nStorage Type: NVMe", "error": null },
                { "letter": "G:", "text": "BypassIo on \"G:\\\" is not currently supported.\nStatus: 506 (At least one minifilter does not support bypass IO)\nDriver: wof.sys\nReason: The specified minifilter does not support bypass IO.", "error": null }
            ],
            "search": { "service": "Running", "start": "Automatic", "error": null, "volumes": [ { "letter": "C:", "indexed": true }, { "letter": "G:", "indexed": false } ] },
            "defrag": { "text": "Ready", "error": null },
            "storage_sense": { "value": 1, "error": null }
        })
    }

    #[test]
    fn power_scheme_reads_the_guid_and_the_name_in_any_language() {
        assert_eq!(parse_power_scheme("Power Scheme GUID: 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c  (High performance)"), Some(("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".into(), "High performance".into())));
        // German Windows labels the line differently; the GUID is what is rated
        assert_eq!(parse_power_scheme("Stromsparplan-GUID: 381B4222-F694-41F0-9685-FF5BB260DF2E  (Ausgeglichen)"), Some(("381b4222-f694-41f0-9685-ff5bb260df2e".into(), "Ausgeglichen".into())));
        assert_eq!(parse_power_scheme("no scheme here"), None);
        assert_eq!(parse_power_scheme("GUID 12345678-1234-1234-1234-12345678 (short)"), None, "a malformed GUID is not a GUID");
    }

    #[test]
    fn power_plans_are_rated_by_guid_and_a_custom_plan_is_information_only() {
        assert_eq!(rate_power_scheme(HIGH_PERFORMANCE), "ok");
        assert_eq!(rate_power_scheme(ULTIMATE_PERFORMANCE), "ok");
        assert_eq!(rate_power_scheme(BALANCED), "note");
        assert_eq!(rate_power_scheme(POWER_SAVER), "note");
        assert_eq!(rate_power_scheme("12345678-1234-1234-1234-123456789abc"), "info");
    }

    #[test]
    fn aspm_ac_index_is_read_as_hex() {
        assert_eq!(parse_aspm_ac("    Current AC Power Setting Index: 0x00000000"), Some(0));
        assert_eq!(parse_aspm_ac("    Current AC Power Setting Index: 0x00000001\r\n"), Some(1));
        assert_eq!(parse_aspm_ac("    Current AC Power Setting Index: 0x00000002"), Some(2));
        assert_eq!(parse_aspm_ac("Current AC Power Setting Index: 1"), None, "no 0x prefix means the output is not the one we expect");
        assert_eq!(parse_aspm_ac("nothing"), None);
    }

    #[test]
    fn bypassio_supported_and_vetoed_forms_both_parse() {
        let ok = parse_bypassio("BypassIo on \"C:\\\" is currently supported\nStorage Type: NVMe").unwrap();
        assert_eq!((ok.supported, ok.driver, ok.reason), (true, None, None));
        let vetoed = parse_bypassio("BypassIo on \"G:\\\" is not currently supported.\nStatus: 506 (x)\nDriver: wof.sys\nReason: The specified minifilter does not support bypass IO.").unwrap();
        assert!(!vetoed.supported);
        assert_eq!(vetoed.driver.as_deref(), Some("wof.sys"));
        assert_eq!(vetoed.reason.as_deref(), Some("The specified minifilter does not support bypass IO."));
        let one_line = parse_bypassio("BypassIo on \"G:\\\" is not currently supported. | Driver: MBAMFarflt | Reason: The specified minifilter does not support bypass IO.").unwrap();
        assert_eq!(one_line.driver.as_deref(), Some("MBAMFarflt"));
        assert!(parse_bypassio("access is denied").is_none(), "text that says neither is unknown, not off");
        // a VHD answers "partially supported" with the veto on the lines after it, and no Driver or Reason label
        let partial = parse_bypassio("BypassIo on \"R:\\\" is partially supported\r\n    Volume stack bypass is disabled (vhdmp.sys)\r\n    Storage Type:   FileBackedVirtual\r\n    Storage Driver: Not BypassIo Compatible").unwrap();
        assert!(!partial.supported);
        assert_eq!(partial.driver, None);
        assert_eq!(partial.reason.as_deref(), Some("Volume stack bypass is disabled (vhdmp.sys); Storage Type:   FileBackedVirtual; Storage Driver: Not BypassIo Compatible"));
    }

    #[test]
    fn a_complete_payload_gives_every_new_row_with_its_status() {
        let rows = new_rows(&fixture());
        let find = |id: &str| rows.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(find("power-plan").status, "note");
        assert_eq!(find("power-plan").value, "Balanced (381b4222-f694-41f0-9685-ff5bb260df2e)");
        assert_eq!(find("aspm").status, "note");
        assert_eq!(find("aspm").value, "Moderate power savings (plugged in)");
        assert_eq!(find("write-cache.0").status, "ok");
        assert!(find("write-cache.0").value.contains("Power-loss protection: no"));
        assert_eq!(find("write-cache.1").status, "unknown");
        assert!(find("write-cache.1").value.starts_with("Unknown: Windows did not report"));
        assert_eq!(find("bypassio").status, "note", "one vetoed volume makes the card a note");
        assert!(find("bypassio").value.contains("C: on"), "{}", find("bypassio").value);
        assert!(find("bypassio").value.contains("G: off. Vetoed by: wof.sys. Reason: The specified minifilter does not support bypass IO."), "{}", find("bypassio").value);
        assert_eq!(find("search-service").status, "note");
        assert_eq!(find("search-index").status, "note", "indexing on while the service runs is a note");
        assert!(find("search-index").value.contains("C: indexed"));
        assert!(find("search-index").value.contains("G: not indexed"));
        assert_eq!(find("optimize-drives").status, "note");
        assert_eq!(find("storage-sense").status, "note");
        assert!(rows.iter().all(|r| !r.read.is_empty() && !r.why.is_empty()), "every card says what it reads and why it matters");
    }

    #[test]
    fn bypassio_and_indexing_are_one_card_each_listing_every_volume() {
        let raw = fixture();
        let rows = new_rows(&raw);
        assert_eq!(rows.iter().filter(|r| r.id.starts_with("bypassio")).count(), 1);
        assert_eq!(rows.iter().filter(|r| r.id.starts_with("search-index")).count(), 1);
        let all_on = json!({ "bypassio": [ { "letter": "C:", "text": "currently supported", "error": null } ] });
        assert_eq!(bypassio_rows(&all_on)[0].status, "ok");
        let failed = json!({ "bypassio": [ { "letter": "C:", "text": "", "error": "fsutil needs administrator rights" } ] });
        let row = &bypassio_rows(&failed)[0];
        assert_eq!((row.status, row.value.as_str()), ("unknown", "Unknown: C: fsutil needs administrator rights"));
    }

    #[test]
    fn a_missing_flush_value_reads_as_the_windows_default_and_a_present_one_is_shown_raw() {
        let raw = json!({ "disks": [
            { "index": 4, "name": "SB-RKT4P", "cache": true, "plp": false, "flush_raw": "not set", "error": null },
            { "index": 1, "name": "E18", "cache": true, "plp": false, "flush_raw": 1, "error": null }
        ] });
        let rows = new_rows(&raw);
        let default = rows.iter().find(|r| r.id == "write-cache.4").unwrap();
        assert!(default.value.contains("Flush setting: not set (Windows default)"), "{}", default.value);
        let set = rows.iter().find(|r| r.id == "write-cache.1").unwrap();
        assert!(set.value.contains("Flush setting: registry value 1 (meaning not verified)"), "{}", set.value);
    }

    #[test]
    fn a_check_that_failed_becomes_an_unknown_card_and_the_others_still_show() {
        let mut raw = fixture();
        raw["power_scheme"] = json!({ "text": "", "error": "powercfg could not run" });
        raw["defrag"] = json!({ "text": "", "error": "Access is denied" });
        raw.as_object_mut().unwrap().remove("storage_sense");
        let rows = new_rows(&raw);
        let power = rows.iter().find(|r| r.id == "power-plan").unwrap();
        assert_eq!((power.status, power.value.as_str()), ("unknown", "Unknown: powercfg could not run"));
        assert_eq!(rows.iter().find(|r| r.id == "optimize-drives").unwrap().value, "Unknown: Access is denied");
        assert_eq!(rows.iter().find(|r| r.id == "storage-sense").unwrap().status, "unknown", "a missing section is not collected, so it is unknown");
        assert_eq!(rows.iter().find(|r| r.id == "aspm").unwrap().status, "note", "other checks are unaffected");
    }

    #[test]
    fn an_empty_or_odd_payload_never_panics_and_never_says_ok() {
        for raw in [json!(null), json!({}), json!({ "disks": "not a list", "bypassio": [{}], "search": { "volumes": [{}] } })] {
            let rows = new_rows(&raw);
            assert!(!rows.is_empty());
            assert!(rows.iter().all(|r| r.status != "ok" || !r.value.starts_with("Unknown")));
            assert!(rows.iter().filter(|r| r.status == "ok").all(|r| r.id != "power-plan" && r.id != "aspm"), "no reading, no good mark");
        }
    }

    /// The script's code with every quoted string removed. The "how to change it" texts are quoted and are not run.
    fn code_outside_quotes(script: &str) -> String {
        let mut out = String::new();
        let mut quote: Option<char> = None;
        for c in script.chars() {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == '\'' || c == '"' => quote = Some(c),
                None => out.push(c),
            }
        }
        out.to_ascii_lowercase()
    }

    #[test]
    fn the_settings_script_only_reads() {
        // Code outside quoted text is what runs. These cmdlets and commands change something, so none may run.
        let code = code_outside_quotes(SCRIPT);
        for banned in ["set-", "remove-", "enable-", "disable-", "start-service", "stop-service", "restart-service", "optimize-volume", "defrag.exe", "powercfg /set", "fsutil behavior set", "invoke-cimmethod", "clear-", "format-", "add-mp", "reset-", "bypassio set", "sc config", "sc.exe", "schtasks /change"] {
            assert!(!code.contains(banned), "tuning.ps1 must stay read-only, found {banned:?} in code");
        }
    }
}

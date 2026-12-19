//! One-time model proposals, bound to the app state at request time.
use std::collections::HashMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn has_only_keys(value: &Value, allowed: &[&str]) -> bool {
    value.as_object().is_some_and(|map| map.keys().all(|key| allowed.contains(&key.as_str())))
}
fn uint(value: &Value) -> Option<u64> { value.as_u64() }
fn in_uint(value: &Value, min: u64, max: u64) -> bool { uint(value).is_some_and(|n| (min..=max).contains(&n)) }
/// A whole number with a lower bound only: run-time fields have no ceiling (no ceilings on what a run can do).
fn at_least(value: &Value, min: u64) -> bool { uint(value).is_some_and(|n| n >= min) }
fn optional(value: &Value, key: &str, valid: impl FnOnce(&Value) -> bool) -> bool {
    value.get(key).is_none_or(valid)
}
fn one_of(value: &Value, choices: &[&str]) -> bool { value.as_str().is_some_and(|s| choices.contains(&s)) }
fn decimal_syntax(value: &str) -> bool {
    let mut parts = value.split('.');
    let whole = parts.next().unwrap_or_default();
    let fraction = parts.next();
    !whole.is_empty() && whole.bytes().all(|b| b.is_ascii_digit()) &&
        fraction.is_none_or(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) && parts.next().is_none()
}
fn valid_distribution(value: &Value) -> bool {
    let Some(s) = value.as_str() else { return false };
    if s == "uniform" { return true; }
    let Some((kind, parameter)) = s.split_once(':') else { return false };
    ["zipf", "pareto", "normal"].contains(&kind) && decimal_syntax(parameter)
}
fn valid_tuning(value: &Value) -> bool {
    has_only_keys(value, &["loop_mode", "stats", "clock", "priority", "open", "prealloc", "cycles"]) &&
        optional(value, "loop_mode", |v| one_of(v, &["batch", "lookaside"])) &&
        optional(value, "stats", |v| one_of(v, &["full", "lean"])) &&
        optional(value, "clock", |v| one_of(v, &["submit", "batch"])) &&
        optional(value, "priority", |v| one_of(v, &["normal", "above_normal", "highest"])) &&
        optional(value, "open", |v| one_of(v, &["mapio", "diskspd"])) &&
        optional(value, "prealloc", |v| v == false) && optional(value, "cycles", |v| v.is_boolean())
}
fn valid_row(row: &Value, size_mb: u64, sync_q1: bool) -> bool {
    const KEYS: &[&str] = &["id", "name", "seq", "bs", "read", "qd", "threads", "secs", "ramp", "stop", "stopVal", "cap", "pre", "delay_s", "flush", "split_bytes", "offset_mb", "range_mb", "align", "dist", "no_repeat", "norandommap", "rate_iops", "rate_mbps", "latency_target_us", "compress_pct", "dedupe_pct", "warm_source", "trim_pct", "think_us", "fsync_every", "fsync_at_close", "file_count", "repeat", "engine", "ds_format", "ds_destination", "ds_staging_mb", "ds_batch_size", "ds_queue_capacity", "ds_cpu_threads", "ds_sustained", "ds_submit_threads", "ds_access_pattern", "ds_compress_preset", "ds_workload_mode", "ds_vram_ring_mb", "ds_validate_spot_chunks"];
    if !has_only_keys(row, KEYS) { return false; }
    let Some(id) = row.get("id").and_then(Value::as_str) else { return false };
    // The row name is a label only (the series file name takes its first 48 sanitized characters): any length is accepted.
    if row.get("name").and_then(Value::as_str).is_none() { return false; }
    let Some(bs) = row.get("bs").and_then(uint) else { return false };
    let Some(qd) = row.get("qd").and_then(uint) else { return false };
    let Some(threads) = row.get("threads").and_then(uint) else { return false };
    let Some(read) = row.get("read").and_then(uint) else { return false };
    let Some(stop) = row.get("stop").and_then(Value::as_str) else { return false };
    if id.is_empty() || !row.get("seq").is_some_and(Value::is_boolean) ||
        !(512..=size_mb.saturating_mul(1_048_576)).contains(&bs) || bs % 512 != 0 || qd == 0 || qd > 65_536 ||
        threads == 0 || read > 100 ||
        !["time", "ops", "bytes", "steady"].contains(&stop) { return false; }
    let stop_val = row.get("stopVal");
    let stop_num = stop_val.and_then(Value::as_f64);
    if !optional(row, "secs", |v| at_least(v, 1)) || !optional(row, "ramp", |v| at_least(v, 0)) ||
        !optional(row, "cap", |v| at_least(v, 1)) || !optional(row, "delay_s", |v| at_least(v, 0)) ||
        !optional(row, "repeat", |v| at_least(v, 1)) { return false; }
    if (stop == "ops" || stop == "bytes") && stop_val.is_none() { return false; }
    if stop == "ops" && !stop_val.is_some_and(|v| in_uint(v, 1, 9_007_199_254_740_991)) { return false; }
    if stop == "bytes" && !stop_num.is_some_and(|n| n.is_finite() && n > 0.0 && (n * 1_048_576.0).fract() == 0.0 && n * 1_048_576.0 <= 9_007_199_254_740_991.0) { return false; }
    if stop == "steady" && stop_val.is_some() && !stop_val.is_some_and(|v| at_least(v, 1)) { return false; }
    if stop_val.is_some() && stop != "ops" && stop != "bytes" && stop != "steady" { return false; }
    for key in ["pre", "flush", "split_bytes", "no_repeat", "norandommap", "fsync_at_close"] { if !optional(row, key, |v| v.is_boolean()) { return false; } }
    if !optional(row, "file_count", |v| in_uint(v, 1, u64::from(u32::MAX))) { return false; }
    for key in ["offset_mb", "range_mb", "align", "rate_iops", "latency_target_us", "think_us", "fsync_every"] {
        if !optional(row, key, |v| uint(v).is_some_and(|n| n <= 9_007_199_254_740_991)) { return false; }
    }
    if !optional(row, "fsync_every", |v| in_uint(v, 0, u32::MAX as u64)) { return false; }
    let size = size_mb.saturating_mul(1_048_576);
    let offset = row.get("offset_mb").and_then(uint).unwrap_or(0).saturating_mul(1_048_576);
    let align = row.get("align").and_then(uint).unwrap_or(bs);
    if align < 512 || !align.is_multiple_of(512) || offset > size.saturating_sub(bs) || !offset.is_multiple_of(align) { return false; }
    if row.get("range_mb").and_then(uint).is_some_and(|range| range.saturating_mul(1_048_576) < bs || range.saturating_mul(1_048_576) > size.saturating_sub(offset)) { return false; }
    if !optional(row, "compress_pct", |v| in_uint(v, 0, 100)) || !optional(row, "dedupe_pct", |v| in_uint(v, 0, 100)) ||
        !optional(row, "trim_pct", |v| v.as_u64() == Some(0)) || !optional(row, "warm_source", |v| v.is_boolean()) ||
        !optional(row, "rate_mbps", |v| v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0)) ||
        !optional(row, "dist", valid_distribution) { return false; }
    if !optional(row, "engine", |v| one_of(v, &["win32", "dstorage"])) ||
        !optional(row, "ds_format", |v| one_of(v, &["uncompressed", "gpugdeflate", "cpugdeflate", "gpuzstd", "cpuzstd", "gpugacl", "cpugacl"])) ||
        !optional(row, "ds_destination", |v| one_of(v, &["memory", "gpu"])) ||
        !optional(row, "ds_staging_mb", |v| in_uint(v, 0, u32::MAX as u64)) || !optional(row, "ds_batch_size", |v| in_uint(v, 0, u32::MAX as u64)) ||
        !optional(row, "ds_queue_capacity", |v| in_uint(v, 0, u16::MAX as u64)) || !optional(row, "ds_cpu_threads", |v| at_least(v, 0)) ||
        !optional(row, "ds_sustained", |v| v.is_boolean()) || !optional(row, "ds_submit_threads", |v| at_least(v, 0)) ||
        !optional(row, "ds_access_pattern", |v| one_of(v, &["sequential", "random", "mixed_game"])) ||
        !optional(row, "ds_compress_preset", |v| one_of(v, &["raw_assets", "game_mix", "high_entropy"])) ||
        !optional(row, "ds_workload_mode", |v| one_of(v, &["sustained", "level_load", "open_world_random", "sustained_thermal"])) ||
        !optional(row, "ds_vram_ring_mb", |v| in_uint(v, 1, u32::MAX as u64)) || !optional(row, "ds_validate_spot_chunks", |v| in_uint(v, 0, usize::MAX as u64)) { return false; }
    let ds_fields = ["ds_format", "ds_destination", "ds_staging_mb", "ds_batch_size", "ds_queue_capacity", "ds_cpu_threads", "ds_sustained", "ds_submit_threads", "ds_access_pattern", "ds_compress_preset", "ds_workload_mode", "ds_vram_ring_mb", "ds_validate_spot_chunks"];
    if ds_fields.iter().any(|key| row.get(key).is_some()) && row.get("engine").and_then(Value::as_str) != Some("dstorage") { return false; }
    if row.get("engine").and_then(Value::as_str) == Some("dstorage") && (read != 100 || stop != "time") { return false; }
    !(row.get("fsync_every").and_then(uint).is_some_and(|n| n > 0 && (!sync_q1 || qd != 1)))
}
/// A start that Cell reviewed (it carries a reviewed target identity) must send the profile it was reviewed with, and that
/// profile must still pass the validator that proposals pass. Manual starts carry no reviewed identity and are unchanged.
pub(crate) fn reviewed_start_profile(has_reviewed_identity: bool, profile: Option<&Value>) -> Result<(), String> {
    if !has_reviewed_identity {
        return Ok(());
    }
    match profile {
        Some(profile) if valid_profile(profile) => Ok(()),
        Some(_) => Err("The benchmark profile changed or no longer validates; request a new review.".into()),
        None => Err("The reviewed benchmark profile is missing; request a new review.".into()),
    }
}

pub(crate) fn valid_profile(profile: &Value) -> bool {
    // The same keys the app's validator (assistantActions.ts validProfile) takes from an assistant: never a PTS plan, a
    // fullness sweep or the quiet-gate skip, which only the editor, the file importer and the catalog may carry.
    const KEYS: &[&str] = &["id", "lane", "summary", "sources", "caveats", "verify", "verify_algo", "verify_ram_pct", "flush_timeout_s", "sync_q1_auto", "numa", "large_pages", "separate_buffers", "trim_prealloc_opt_in", "skip_sub_sector_rows", "quiet_gate", "name", "headline_policy", "size_mb", "secs", "repeat", "gap_ms", "pass_gap_ms", "warmup", "unbuffered", "write_through", "pattern", "affinity", "affinity_start", "affinity_list", "sync_q1", "per_entry_stamp", "seed", "tuning", "sprandom", "spr_op", "spr_num_regions", "spr_cache_mb", "allow_busy_drive", "ds_standard_id", "rows"];
    if !has_only_keys(profile, KEYS) { return false; }
    let text = |v: &Value, max: usize| v.as_str().is_some_and(|s| s.chars().count() <= max);
    let texts = |v: &Value| v.as_array().is_some_and(|a| a.len() <= 100 && a.iter().all(|u| text(u, 2000)));
    if !optional(profile, "id", |v| v.as_str().is_some_and(|s| (1..=80).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))) ||
        !optional(profile, "lane", |v| one_of(v, &["consumer", "prosumer", "enterprise", "custom"])) ||
        !optional(profile, "summary", |v| text(v, 2000)) || !optional(profile, "sources", texts) || !optional(profile, "caveats", texts) { return false; }
    if !optional(profile, "verify", |v| one_of(v, &["off", "on_read", "write_then_verify"])) ||
        !optional(profile, "verify_algo", |v| one_of(v, &["crc32c", "xxhash64", "sha256"])) ||
        !optional(profile, "verify_ram_pct", |v| in_uint(v, 0, 100)) || !optional(profile, "flush_timeout_s", |v| at_least(v, 0)) ||
        !optional(profile, "numa", |v| v.as_str().is_some_and(|s| s == "none" || s == "local" ||
            s.strip_prefix("node:").is_some_and(|n| (1..=3).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())))) { return false; }
    for key in ["large_pages", "separate_buffers", "trim_prealloc_opt_in", "skip_sub_sector_rows", "sync_q1_auto"] { if !optional(profile, key, Value::is_boolean) { return false; } }
    if !optional(profile, "quiet_gate", |v| v.as_object().is_some() && has_only_keys(v, &["cpu_max_pct", "disk_max_mbps", "disk_max_iops", "refuse"]) &&
        ["cpu_max_pct", "disk_max_mbps", "disk_max_iops"].iter().all(|k| optional(v, k, |x| x.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0))) &&
        optional(v, "refuse", Value::is_boolean)) { return false; }
    if profile.get("name").and_then(Value::as_str).is_none() { return false; }
    let Some(size_mb) = profile.get("size_mb").and_then(uint) else { return false };
    if size_mb == 0 || !profile.get("secs").is_some_and(|v| at_least(v, 1)) ||
        !profile.get("repeat").is_some_and(|v| at_least(v, 1)) || !profile.get("gap_ms").is_some_and(|v| at_least(v, 0)) ||
        !profile.get("unbuffered").is_some_and(Value::is_boolean) || !profile.get("write_through").is_some_and(Value::is_boolean) ||
        !profile.get("pattern").is_some_and(|v| one_of(v, &["random", "zero", "repeat", "unique", "cdm_z"])) { return false; }
    if !optional(profile, "headline_policy", |v| one_of(v, &["median", "peak"])) ||
        !optional(profile, "affinity", |v| one_of(v, &["auto", "none", "round_robin", "spread_cores", "l3_local", "p_first", "e_first", "groups"])) ||
        !optional(profile, "pass_gap_ms", |v| at_least(v, 0)) || !optional(profile, "affinity_start", |v| in_uint(v, 0, u32::MAX as u64)) ||
        !optional(profile, "seed", |v| in_uint(v, 0, 9_007_199_254_740_991)) ||
        !optional(profile, "spr_num_regions", |v| in_uint(v, 0, u32::MAX as u64)) || !optional(profile, "spr_cache_mb", |v| at_least(v, 0)) { return false; }
    for key in ["warmup", "sync_q1", "per_entry_stamp", "sprandom"] { if !optional(profile, key, |v| v.is_boolean()) { return false; } }
    if !optional(profile, "allow_busy_drive", |v| v.is_boolean()) || !optional(profile, "ds_standard_id", |v| one_of(v, &["MapIO-DS-v1-8G", "MapIO-DS-v1-32G"])) { return false; }
    if !optional(profile, "affinity_list", |v| v.as_array().is_some_and(|a| a.iter().all(|x| in_uint(x, 0, u32::MAX as u64)))) ||
        !optional(profile, "spr_op", |v| v.as_f64().is_some_and(|n| n.is_finite() && (0.01..=0.99).contains(&n))) ||
        !optional(profile, "tuning", valid_tuning) { return false; }
    let Some(rows) = profile.get("rows").and_then(Value::as_array) else { return false };
    if rows.is_empty() { return false; }
    let mut ids = std::collections::HashSet::new();
    if !rows.iter().all(|row| row.get("id").and_then(Value::as_str).is_some_and(|id| ids.insert(id)) && valid_row(row, size_mb, profile.get("sync_q1").and_then(Value::as_bool).unwrap_or(false))) { return false; }
    if let Some(id) = profile.get("ds_standard_id").and_then(Value::as_str) {
        let expected_size = if id == "MapIO-DS-v1-8G" { 8192 } else { 32768 };
        if size_mb != expected_size || !rows.iter().all(|row| row.get("engine").and_then(Value::as_str) == Some("dstorage")) { return false; }
    }
    true
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProposalState {
    pub profile_revision: u64,
    pub target_revision: u64,
    pub target: Option<String>,
    pub raw: bool,
    pub job_id: Option<String>,
    pub result_ids: Vec<u64>,
}
impl ProposalState {
    pub fn valid(&self) -> bool {
        self.profile_revision <= 9_007_199_254_740_991 && self.target_revision <= 9_007_199_254_740_991 && self.result_ids.len() <= 10000 &&
        self.target.as_ref().is_none_or(|s| !s.is_empty() && s.len() <= 32768) &&
        self.job_id.as_ref().is_none_or(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) &&
        self.result_ids.iter().all(|&id| id > 0 && id <= 9_007_199_254_740_991)
    }
}
fn allowed(action: &Value, state: &ProposalState) -> bool {
    match action.get("kind").and_then(Value::as_str) {
        Some("propose_profile") => action.get("base_revision").and_then(Value::as_u64) == Some(state.profile_revision) &&
            state.job_id.is_none() && action.get("profile").is_some_and(valid_profile),
        Some("request_start") => state.target.as_deref().is_some_and(|s| s != "ALL") && !state.raw && state.job_id.is_none(),
        Some("request_stop") => action.get("job_id").and_then(Value::as_str) == state.job_id.as_deref() && state.job_id.is_some(),
        Some("select_result") => action.get("result_id").and_then(Value::as_u64).is_some_and(|id| state.result_ids.contains(&id)),
        Some("navigate_tab") => action.get("tab").and_then(Value::as_str).is_some_and(|tab| crate::assistant_runtime::MAPIO_TAB_IDS.contains(&tab)),
        _ => false,
    }
}
pub(crate) fn target_identity(target: &str) -> Option<String> {
    crate::target_identity::identity(target)
}
#[cfg(test)]
pub(crate) fn validate_target_identity(target: &str, expected: &str) -> Result<(), String> {
    crate::target_identity::validate_target(target, expected)
}
#[derive(Default)]
pub struct ProposalStore { pending: HashMap<String, (Value, ProposalState, Option<String>)> }
impl ProposalStore {
    pub fn issue(&mut self, arguments: &str, state: &ProposalState) -> Result<(String, Value), String> {
        if !state.valid() || !crate::assistant_runtime::valid_action_envelope(arguments) { return Err("Invalid proposal".into()); }
        let action: Value = serde_json::from_str(arguments).map_err(|_| "Invalid proposal")?;
        if !allowed(&action, state) { return Err("Proposal does not match the current benchmark state".into()); }
        let identity = if action.get("kind").and_then(Value::as_str) == Some("request_start") {
            Some(target_identity(state.target.as_deref().ok_or("No file target is selected")?).ok_or("Cannot identify the selected file target")?)
        } else { None };
        if self.pending.len() >= 128 {
            if let Some(old) = self.pending.keys().next().cloned() { self.pending.remove(&old); }
        }
        let mut bytes = [0u8; 16];
        getrandom::getrandom(&mut bytes).map_err(|_| "Cannot create proposal identifier")?;
        let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        if self.pending.contains_key(&id) { return Err("Cannot create a unique proposal identifier".into()); }
        self.pending.insert(id.clone(), (action.clone(), state.clone(), identity));
        Ok((id, action))
    }
    pub fn approve(&mut self, id: &str, current: &ProposalState) -> Result<(Value, Option<String>), String> {
        let (action, original, identity) = self.pending.remove(id).ok_or("Proposal is no longer available")?;
        if !current.valid() || original.profile_revision != current.profile_revision || original.target_revision != current.target_revision || original.target != current.target || original.raw != current.raw || original.job_id != current.job_id || !allowed(&action, current) {
            return Err("The target, profile, job, or result changed; request a new review".into());
        }
        if let Some(expected) = identity.as_deref() {
            let actual = current.target.as_deref().and_then(target_identity).ok_or("Cannot identify the selected file target")?;
            if actual != expected { return Err("The selected target identity changed; request a new review".into()); }
        }
        Ok((action, identity))
    }
    pub fn discard(&mut self, id: &str) { self.pending.remove(id); }
    pub fn clear(&mut self) { self.pending.clear(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct TargetFixture(std::path::PathBuf);
    impl Drop for TargetFixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    fn state() -> (TargetFixture, ProposalState) {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("mapio-assistant-target-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let target = path.to_string_lossy().into_owned();
        (TargetFixture(path), ProposalState { profile_revision: 2, target_revision: 3, target: Some(target), raw: false, job_id: None, result_ids: vec![7] })
    }
    fn profile() -> Value {
        serde_json::json!({
            "name":"Fixture profile", "size_mb":1024, "secs":5, "repeat":1, "gap_ms":100,
            "unbuffered":true, "write_through":true, "pattern":"random",
            "rows":[{"id":"row-1","name":"4K read","seq":false,"bs":4096,"read":100,"qd":1,"threads":1,"stop":"time"}]
        })
    }
    #[test]
    fn profile_validation_takes_the_keys_the_app_validator_takes() {
        let mut p = profile();
        for (k, v) in [("verify", serde_json::json!("write_then_verify")), ("verify_algo", serde_json::json!("xxhash64")), ("verify_ram_pct", serde_json::json!(40)),
            ("flush_timeout_s", serde_json::json!(0)), ("numa", serde_json::json!("node:1")), ("large_pages", serde_json::json!(true)),
            ("separate_buffers", serde_json::json!(false)), ("trim_prealloc_opt_in", serde_json::json!(true)), ("skip_sub_sector_rows", serde_json::json!(true)),
            ("sync_q1_auto", serde_json::json!(false)), ("id", serde_json::json!("tom-block-sweep")), ("lane", serde_json::json!("enterprise")),
            ("summary", serde_json::json!("x")), ("sources", serde_json::json!(["https://example.com"])), ("caveats", serde_json::json!([])),
            ("affinity", serde_json::json!("p_first")), ("quiet_gate", serde_json::json!({"cpu_max_pct": 10.0, "refuse": false}))] {
            p[k] = v;
            assert!(valid_profile(&p), "{k} is accepted, as the app's validator accepts it");
        }
        for (k, v) in [("verify", serde_json::json!("always")), ("verify_algo", serde_json::json!("md5")), ("verify_ram_pct", serde_json::json!(101)),
            ("flush_timeout_s", serde_json::json!(-1)), ("numa", serde_json::json!("node:1234")), ("id", serde_json::json!("has space")),
            ("quiet_gate", serde_json::json!({"cpu_max_pct": -1.0})), ("quiet_gate", serde_json::json!({"other": 1})),
            ("pts", serde_json::json!({"test": "iops"})), ("dev_skip_quiet_gate", serde_json::json!(true)), ("sweep", serde_json::json!({"kind": "fullness", "levels_pct": [0]}))] {
            let mut bad = profile();
            bad[k] = v;
            assert!(!valid_profile(&bad), "{k} = {} is refused", bad[k]);
        }
    }
    #[test]
    fn profile_validation_rejects_extra_fields_invalid_values_and_silent_adjustments() {
        let mut p = profile();
        assert!(valid_profile(&p));
        p["unknown"] = serde_json::json!(true);
        assert!(!valid_profile(&p));
        let mut p = profile(); p["rows"][0]["unexpected"] = serde_json::json!(1);
        assert!(!valid_profile(&p));
        let mut p = profile(); p["rows"][0]["bs"] = serde_json::json!(513);
        assert!(!valid_profile(&p));
        let mut p = profile(); p["rows"][0]["align"] = serde_json::json!(3072); p["rows"][0]["offset_mb"] = serde_json::json!(1);
        assert!(!valid_profile(&p));
        let mut p = profile(); p["rows"][0]["qd"] = serde_json::json!(65536);
        assert!(valid_profile(&p), "NVMe queue depth up to 65536 per queue is a real limit and is accepted");
        p["rows"][0]["qd"] = serde_json::json!(65537);
        assert!(!valid_profile(&p), "above 65536 per queue is refused");
        let mut p = profile(); p["sync_q1"] = serde_json::json!(true); p["rows"][0]["fsync_every"] = serde_json::json!(u32::MAX as u64 + 1);
        assert!(!valid_profile(&p));
        let mut p = profile(); p["rows"][0]["stop"] = serde_json::json!("ops"); p["rows"][0]["stopVal"] = serde_json::json!(1);
        assert!(valid_profile(&p));
        p["rows"][0]["cap"] = serde_json::json!(1); p["rows"][0]["secs"] = serde_json::json!(5);
        assert!(valid_profile(&p), "a stated cap below the run no longer refuses it");
        p["rows"][0]["cap"] = serde_json::json!(0);
        assert!(!valid_profile(&p), "cap must be positive");
        let mut p = profile(); p["rows"][0]["stop"] = serde_json::json!("ops"); p["rows"][0]["stopVal"] = serde_json::json!(1); p["rows"][0].as_object_mut().unwrap().remove("secs");
        p["secs"] = serde_json::json!(5); p["rows"][0]["cap"] = serde_json::json!(1);
        assert!(valid_profile(&p));
        let mut p = profile(); p["tuning"] = serde_json::json!({"prealloc":true});
        assert!(!valid_profile(&p));
    }
    #[test]
    fn a_proposal_with_large_run_limits_is_accepted() {
        // Run-time ceilings are gone: cap, stopVal (steady), ramp and secs take any whole value the engine can store.
        let mut p = profile();
        p["secs"] = serde_json::json!(86400);
        p["rows"][0]["stop"] = serde_json::json!("steady");
        p["rows"][0]["stopVal"] = serde_json::json!(86400);
        p["rows"][0]["cap"] = serde_json::json!(86400);
        p["rows"][0]["ramp"] = serde_json::json!(3600);
        p["rows"][0]["secs"] = serde_json::json!(86400);
        p["rows"][0]["repeat"] = serde_json::json!(1000);
        p["gap_ms"] = serde_json::json!(3_600_000);
        assert!(valid_profile(&p));
    }
    #[test]
    fn a_30_day_and_a_365_day_run_are_accepted_on_a_row_and_the_profile() {
        // No duration ceiling of any size: 30 days and one year, on the profile and on a row.
        for secs in [2_592_000u64, 31_536_000] {
            let mut p = profile();
            p["secs"] = serde_json::json!(secs);
            p["rows"][0]["secs"] = serde_json::json!(secs);
            p["rows"][0]["stop"] = serde_json::json!("time");
            assert!(valid_profile(&p), "{secs} s run on profile and row");
        }
    }
    #[test]
    fn queue_depth_threads_block_size_and_size_have_no_arbitrary_cap() {
        // QD 256 / threads 64 / a 2 GiB product were caps below real drives; only the real limits remain.
        let mut p = profile();
        p["size_mb"] = serde_json::json!(1);
        assert!(valid_profile(&p), "a 1 MB profile is a valid file size");
        p["size_mb"] = serde_json::json!(1 << 22);
        p["rows"][0]["bs"] = serde_json::json!(1 << 20);
        p["rows"][0]["qd"] = serde_json::json!(1024);
        p["rows"][0]["threads"] = serde_json::json!(256);
        assert!(valid_profile(&p), "QD 1024 x 256 threads x 1 MiB is accepted");
        p["rows"][0]["threads"] = serde_json::json!(0);
        assert!(!valid_profile(&p), "threads must be at least 1");
        p["rows"][0]["threads"] = serde_json::json!(1);
        p["rows"][0]["bs"] = serde_json::json!(512 * 3);
        assert!(valid_profile(&p));
        p["rows"][0]["bs"] = serde_json::json!(513);
        assert!(!valid_profile(&p), "block size must be a multiple of 512");
    }
    #[test]
    fn profile_proposal_is_validated_before_receiving_an_id() {
        let (_target, state) = state();
        let mut store = ProposalStore::default();
        let invalid = serde_json::json!({"version":1,"kind":"propose_profile","base_revision":2,"profile":{"rows":[]}}).to_string();
        assert!(store.issue(&invalid, &state).is_err());
        let valid = serde_json::json!({"version":1,"kind":"propose_profile","base_revision":2,"profile":profile()}).to_string();
        assert!(store.issue(&valid, &state).is_ok());
    }
    #[test]
    fn directstorage_profiles_are_bounded_and_cannot_name_archive_paths() {
        let mut p = profile();
        p["size_mb"] = serde_json::json!(8192);
        p["ds_standard_id"] = serde_json::json!("MapIO-DS-v1-8G");
        p["rows"][0]["engine"] = serde_json::json!("dstorage");
        p["rows"][0]["repeat"] = serde_json::json!(3);
        p["rows"][0]["ds_format"] = serde_json::json!("gpugdeflate");
        p["rows"][0]["ds_destination"] = serde_json::json!("gpu");
        p["rows"][0]["ds_workload_mode"] = serde_json::json!("level_load");
        assert!(valid_profile(&p));
        p["rows"][0]["ds_archive_path"] = serde_json::json!("C:\\private\\data.mds");
        assert!(!valid_profile(&p));
    }
    #[test]
    fn approvals_are_one_time_and_bound_to_target_and_revision() {
        let (_target, state) = state();
        let mut store = ProposalStore::default();
        let (id, _) = store.issue(r#"{"version":1,"kind":"request_start"}"#, &state).unwrap();
        let mut changed = state.clone(); changed.target = Some("other".into());
        assert!(store.approve(&id, &changed).is_err());
        assert!(store.approve(&id, &state).is_err());
        let (id, _) = store.issue(r#"{"version":1,"kind":"request_start"}"#, &state).unwrap();
        assert!(store.approve(&id, &state).is_ok());
        assert!(store.approve(&id, &state).is_err());
        let (id, _) = store.issue(r#"{"version":1,"kind":"request_start"}"#, &state).unwrap();
        let mut changed = state.clone(); changed.target_revision += 2;
        assert!(store.approve(&id, &changed).is_err());
    }
    #[test]
    fn raw_targets_and_fabricated_jobs_or_results_are_rejected() {
        let (_target, state) = state();
        let mut store = ProposalStore::default();
        let mut raw = state.clone(); raw.raw = true;
        assert!(store.issue(r#"{"version":1,"kind":"request_start"}"#, &raw).is_err());
        assert!(store.issue(r#"{"version":1,"kind":"request_stop","job_id":"unknown"}"#, &state).is_err());
        assert!(store.issue(r#"{"version":1,"kind":"select_result","result_id":8}"#, &state).is_err());
    }
    #[test]
    fn navigation_proposals_are_limited_to_app_owned_tabs() {
        let (_target, state) = state();
        let mut store = ProposalStore::default();
        let (id, action) = store.issue(r#"{"version":1,"kind":"navigate_tab","tab":"bench"}"#, &state).unwrap();
        assert_eq!(action["tab"], "bench");
        assert_eq!(store.approve(&id, &state).unwrap().0["kind"], "navigate_tab");
        assert!(store.issue(r#"{"version":1,"kind":"navigate_tab","tab":"https://example.test"}"#, &state).is_err());
    }
    #[test]
    fn reviewed_target_identity_is_checked_again_at_start() {
        let (_fixture, state) = state();
        let target = state.target.unwrap();
        let identity = target_identity(&target).unwrap();
        assert!(validate_target_identity(&target, &identity).is_ok());
        assert!(validate_target_identity(&target, "different-device").is_err());
    }
    #[test]
    fn a_manual_start_needs_no_reviewed_profile_but_a_reviewed_start_must_carry_a_valid_one() {
        assert!(reviewed_start_profile(false, None).is_ok());
        assert!(reviewed_start_profile(true, Some(&profile())).is_ok());
        assert!(reviewed_start_profile(true, None).is_err(), "a reviewed start without its profile is refused");
        let invalid = serde_json::json!({"rows": []});
        assert!(reviewed_start_profile(true, Some(&invalid)).is_err(), "an invalid profile is refused at start");
        let mut extra = profile();
        extra["plan"] = serde_json::json!({"kind": "pts"});
        assert!(reviewed_start_profile(true, Some(&extra)).is_err(), "an editor-only field the assistant path never carries is refused");
    }
    #[test]
    fn every_action_must_carry_version_one_and_no_other_version_is_accepted() {
        let (_fixture, state) = state();
        let mut store = ProposalStore::default();
        assert!(store.issue(r#"{"kind":"request_start"}"#, &state).is_err(), "a missing version is refused");
        assert!(store.issue(r#"{"version":2,"kind":"request_start"}"#, &state).is_err(), "an unknown version is refused");
        assert!(store.issue(r#"{"version":"1","kind":"request_start"}"#, &state).is_err(), "a string version is refused");
        assert!(store.issue(r#"{"version":1,"kind":"request_start"}"#, &state).is_ok());
    }
}

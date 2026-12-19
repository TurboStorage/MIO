//! Manifest schema 3 additions (method 5.1): drive state, trim/fill history and the host-written counter delta. Kept in
//! its own struct so a schema-2 record (no `state` key) loads with every field `Unknown("schema 2 record")`.
#![allow(dead_code)]
use crate::manifest::{unknown, Field};
use serde::{Deserialize, Serialize};

pub const SCHEMA2: &str = "schema 2 record";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DriveState {
    /// purged / trimmed_empty / trimmed_after_fill / filled_valid / dirty_steady
    pub drive_state: Field<String>,
    /// format_ses1_vtunnel, nvme_format_ses1, retrim_volume, fstrim, file_level_trim, delete_only, none ...
    pub state_method: Field<String>,
    pub state_made_utc: Field<String>,
    pub last_trim_utc: Field<String>,
    pub trim_scope: Field<String>,
    /// L0_setting / L1_fs_report / L2_device_cmd / L3_markers / L3_nuse / none
    pub trim_verified: Field<String>,
    pub fill_logical_pct: Field<f64>,
    pub host_written_since_purge_bytes: Field<u64>,
    pub host_written_since_trim_bytes: Field<u64>,
    /// Drive counter (NVMe log 02h Data Units Written) delta over the run, bytes.
    pub host_written_delta_bytes: Field<u64>,
    pub slc_cache_estimate_gb: Field<f64>,
    pub slc_profile_run: Field<String>,
    pub temp_idle_baseline_c: Field<f64>,
    pub fills_done: Field<u64>,
}

impl Default for DriveState {
    fn default() -> Self {
        DriveState::all_unknown(SCHEMA2)
    }
}

impl DriveState {
    pub fn all_unknown(why: &str) -> DriveState {
        DriveState {
            drive_state: unknown(why),
            state_method: unknown(why),
            state_made_utc: unknown(why),
            last_trim_utc: unknown(why),
            trim_scope: unknown(why),
            trim_verified: unknown(why),
            fill_logical_pct: unknown(why),
            host_written_since_purge_bytes: unknown(why),
            host_written_since_trim_bytes: unknown(why),
            host_written_delta_bytes: unknown(why),
            slc_cache_estimate_gb: unknown(why),
            slc_profile_run: unknown(why),
            temp_idle_baseline_c: unknown(why),
            fills_done: unknown(why),
        }
    }

    pub fn rows(&self) -> Vec<(&'static str, String)> {
        vec![
            ("drive_state", self.drive_state.render()),
            ("state_method", self.state_method.render()),
            ("state_made_utc", self.state_made_utc.render()),
            ("last_trim_utc", self.last_trim_utc.render()),
            ("trim_scope", self.trim_scope.render()),
            ("trim_verified", self.trim_verified.render()),
            ("fill_logical_pct", self.fill_logical_pct.render()),
            ("host_written_since_purge_bytes", self.host_written_since_purge_bytes.render()),
            ("host_written_since_trim_bytes", self.host_written_since_trim_bytes.render()),
            ("host_written_delta_bytes", self.host_written_delta_bytes.render()),
            ("slc_cache_estimate_gb", self.slc_cache_estimate_gb.render()),
            ("slc_profile_run", self.slc_profile_run.render()),
            ("temp_idle_baseline_c", self.temp_idle_baseline_c.render()),
            ("fills_done", self.fills_done.render()),
        ]
    }

    /// State after a drive-profile run: the file was deleted and nothing else was done, so the
    /// drive is never labelled `trimmed_empty`; the start state is only what the caller knows.
    #[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
    pub fn after_drive_profile(
        start_state: Option<&str>,
        fills_done: u64,
        cache_gb: Option<f64>,
        run_id: &str,
        drive_delta: Option<u64>,
        free_pct_used: Option<f64>,
        now_utc: &str,
        method: &str,
        trim_verified: &str,
    ) -> DriveState {
        let mut s = DriveState::all_unknown("not part of a drive profile run");
        // A start state the user typed or picked is their word, not a reading of the drive .
        s.drive_state = match start_state {
            Some(v) => unknown(&format!("declared by the user, not measured: {v}")),
            None => unknown("start state not recorded (state_unknown)"),
        };
        s.state_method = Field::Known(method.to_string());
        s.state_made_utc = Field::Known(now_utc.to_string());
        // The trim fields come from the run's own trim outcome (profile::record_trim), set right after this call.
        s.trim_scope = unknown("set from the run's trim outcome");
        s.trim_verified = Field::Known(trim_verified.to_string());
        s.fills_done = Field::Known(fills_done);
        s.slc_profile_run = Field::Known(run_id.to_string());
        // Where fill 1's throughput first stepped down in this one run: kept as a reason, never as a measured cache size.
        if let Some(g) = cache_gb {
            s.slc_cache_estimate_gb = unknown(&format!("not measured: fill 1's write speed first stepped down at {g:.1} GB in this one run; a cache is one possible cause"));
        }
        s.host_written_delta_bytes = match drive_delta {
            Some(d) => Field::Known(d),
            None => unknown("unavailable: no host-written counter readable on this platform or drive"),
        };
        if let Some(p) = free_pct_used {
            s.fill_logical_pct = Field::Known(p);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Manifest;

    #[test]
    fn a_declared_start_state_is_not_stored_as_measured() {
        // Review DP Medium 3: a typed or picked start state is the user's word, not a reading.
        let s = DriveState::after_drive_profile(Some("trimmed_empty"), 2, Some(225.6), "dp-1", None, None, "2026-12-01T00:00:00Z", "delete_only", "none");
        assert!(!s.drive_state.is_known(), "declared, not Known");
        assert!(s.drive_state.render().contains("declared") && s.drive_state.render().contains("trimmed_empty"), "{}", s.drive_state.render());
        // one run's first throughput step is not a measured cache size.
        assert!(!s.slc_cache_estimate_gb.is_known(), "a step, not a cache");
        assert!(s.slc_cache_estimate_gb.render().contains("225.6"), "{}", s.slc_cache_estimate_gb.render());
    }

    #[test]
    fn schema2_record_loads_with_every_new_field_unknown() {
        let mut v = serde_json::to_value(Manifest::empty()).unwrap();
        v.as_object_mut().unwrap().remove("state");
        v["schema"] = 2.into();
        let m: Manifest = serde_json::from_value(v).unwrap();
        assert_eq!(m.state.rows().len(), 14);
        assert!(m.state.rows().iter().all(|(_, v)| v == "null (schema 2 record)"), "{:?}", m.state.rows());
    }

    #[test]
    fn schema3_round_trip_keeps_known_values() {
        let mut m = Manifest::empty();
        m.state = DriveState::after_drive_profile(Some("filled_valid"), 2, Some(226.2), "run1", Some(5), Some(99.9), "2026-11-30T00:00:00Z", "delete_only", "none");
        let back: Manifest = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back.schema, 3);
        assert_eq!(back.state, m.state);
        assert_eq!(back.state.fills_done, Field::Known(2));
    }

    #[test]
    fn profile_end_state_is_never_trimmed_empty() {
        let s = DriveState::after_drive_profile(None, 2, None, "r", None, None, "t", "delete_only", "none");
        assert_ne!(s.drive_state.render(), "trimmed_empty");
        assert!(!s.drive_state.is_known(), "unknown start state stays unknown");
        assert_eq!(s.trim_verified.render(), "none");
        assert!(s.host_written_delta_bytes.render().starts_with("null (unavailable"));
    }
}

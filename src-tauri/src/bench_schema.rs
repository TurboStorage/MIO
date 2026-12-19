//! Schema v3 types for saved benchmark runs. One forward-compatible schema: every field that later phases
//! fill (split direction latency, fine histograms, SMART snapshots, thermals, external engine manifests) is declared
//! here now as `Option` / empty-by-default, so old and new runs share one
//! on-disk shape and there is a single storage migration. Every field is skipped when empty, so a run that fills none
//! of them serializes to exactly the keys it had before this module existed.
use serde::{Deserialize, Serialize};

/// Current `BenchRun::schema_version` for newly recorded runs. Runs saved before v3 read as 0.
pub const SCHEMA_VERSION: u32 = 3;

/// A histogram that stores only its non-empty buckets as `(bucket index, count)`. The 1536-bin fine histogram of a
/// quiet run has a few hundred non-zero bins, so this keeps full resolution without the 1536-number arrays.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct SparseHist(pub Vec<(u16, u64)>);

impl SparseHist {
    pub fn from_dense(bins: &[u64]) -> Self {
        SparseHist(bins.iter().enumerate().filter(|(_, &c)| c != 0).map(|(i, &c)| (i as u16, c)).collect())
    }
    /// Dense form with `len` buckets. Indexes at or past `len` are dropped by the caller's choice of `len`; use the
    /// histogram's own bucket count (1536 for the fine one).
    pub fn to_dense(&self, len: usize) -> Vec<u64> {
        let mut v = vec![0u64; len];
        for &(i, c) in &self.0 {
            if let Some(slot) = v.get_mut(i as usize) {
                *slot = c;
            }
        }
        v
    }
    pub fn total(&self) -> u64 {
        self.0.iter().map(|&(_, c)| c).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Latency of one direction (read, write or trim): the fine histogram plus the summary statistics, in µs.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct DirLat {
    pub hist: SparseHist,
    pub ops: u64,
    pub avg: f64,
    pub min: f64,
    pub max: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub p999: f64,
    pub p9999: f64,
    pub p99999: f64,
    pub p999999: f64,
}

/// A `slat` / `clat` / `lat` summary (submission, completion, total latency), in µs.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct LatSummary {
    pub avg: f64,
    pub min: f64,
    pub max: f64,
    pub p50: f64,
    pub p99: f64,
    pub p999: f64,
}

/// One NVMe SMART / health log capture, taken only before and after a run, never during I/O. `raw` keeps whatever the
/// platform returned that has no named field yet.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct SmartSnapshot {
    pub at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent_used: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_units_read: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_units_written: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_on_hours: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_errors: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub critical_warning: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<serde_json::Value>,
}

/// A 1 Hz temperature sample taken from a non-intrusive OS sensor during a run.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ThermalSample {
    pub t_ms: u64,
    pub temp_c: f64,
    /// Where it came from, e.g. "hwmon:nvme0" or "windows:storage-query".
    pub source: String,
}

/// How one MapIO knob was passed to a reference engine.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct KnobTranslation {
    pub knob: String,
    /// "exact", "approximate" or "unsupported".
    pub fidelity: String,
    pub arg: String,
}

/// A reference engine run (fio, DiskSpd, elbencho, Iometer) recorded beside a native run.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct ExternalEngineManifest {
    pub tool: String,
    pub version: String,
    pub sha256: String,
    pub args: Vec<String>,
    pub knob_translation: Vec<KnobTranslation>,
}

/// Telemetry shared by `TestResult` and `PassDetail` (flattened into both). All empty by default.
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct V3Telemetry {
    /// 1536-bin completion latency histogram (sparse), next to the legacy 192-bin `hist`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fine_hist: Option<SparseHist>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submit_fine_hist: Option<SparseHist>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_lat: Option<DirLat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write_lat: Option<DirLat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trim_lat: Option<DirLat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slat: Option<LatSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clat: Option<LatSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lat: Option<LatSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thermals: Vec<ThermalSample>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify_errors: Option<u64>,
    /// What the backend was asked for and what actually ran (SQPOLL, IOPOLL, fixed buffers, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_backend_flags: Option<serde_json::Value>,
}

/// Run statuses. `refused` (a gate said no before any I/O) and `crashed` (found still "running" at startup) are new in
/// v3; older readers treat any unknown status as "no recorded outcome" and still show the run.
pub const STATUSES: [&str; 6] = ["running", "completed", "stopped", "failed", "refused", "crashed"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::{BenchRun, PassDetail, TestResult, WorkerInfo};

    #[test]
    fn sparse_hist_round_trips_and_is_lossless() {
        let mut dense = vec![0u64; 1536];
        dense[0] = 3;
        dense[700] = 90_000;
        dense[1535] = 1;
        let s = SparseHist::from_dense(&dense);
        assert_eq!(s.0.len(), 3);
        assert_eq!(s.to_dense(1536), dense);
        assert_eq!(s.total(), 90_004);
    }

    #[test]
    fn a_run_that_fills_no_v3_field_serializes_no_new_keys() {
        let v = serde_json::to_value(TestResult::default()).unwrap();
        let o = v.as_object().unwrap();
        for k in ["fine_hist", "submit_fine_hist", "read_lat", "write_lat", "trim_lat", "slat", "clat", "lat", "thermals", "verify_errors", "effective_backend_flags"] {
            assert!(!o.contains_key(k), "{k} must not appear when empty");
        }
        let p = serde_json::to_value(PassDetail::default()).unwrap();
        assert!(!p.as_object().unwrap().contains_key("fine_hist"));
        let r = serde_json::to_value(BenchRun::default()).unwrap();
        for k in ["schema_version", "legacy_downsampled", "smart_before", "smart_after", "external_engine"] {
            assert!(!r.as_object().unwrap().contains_key(k), "{k} must not appear when empty");
        }
        let w = serde_json::to_value(WorkerInfo::default()).unwrap();
        assert!(!w.as_object().unwrap().contains_key("thread_cpu_ns"));
    }

    #[test]
    fn an_old_shape_run_still_deserializes_and_reads_as_schema_zero() {
        let old = serde_json::json!({"id": 7, "label": "old", "drive": "G:", "when": 1, "size_mb": 1024, "secs": 5,
            "unbuffered": true, "write_through": true, "status": "completed", "results": [{"name": "t", "hist": [1, 2, 3], "series": [1.0, 2.0]}]});
        let run: BenchRun = serde_json::from_value(old).unwrap();
        assert_eq!(run.schema_version, 0);
        assert!(!run.legacy_downsampled);
        assert_eq!(run.results[0].hist, vec![1, 2, 3]);
        assert!(run.results[0].v3.fine_hist.is_none());
    }

    #[test]
    fn filled_v3_fields_round_trip() {
        let mut t = TestResult::default();
        t.v3.fine_hist = Some(SparseHist(vec![(5, 10), (900, 2)]));
        t.v3.read_lat = Some(DirLat { ops: 12, avg: 80.5, ..Default::default() });
        t.v3.thermals = vec![ThermalSample { t_ms: 1000, temp_c: 41.0, source: "hwmon:nvme0".into() }];
        let back: TestResult = serde_json::from_value(serde_json::to_value(&t).unwrap()).unwrap();
        assert_eq!(back.v3, t.v3);
        let run = BenchRun { schema_version: SCHEMA_VERSION, smart_before: Some(SmartSnapshot { at_ms: 1, percent_used: Some(2.0), ..Default::default() }), ..Default::default() };
        let back: BenchRun = serde_json::from_value(serde_json::to_value(&run).unwrap()).unwrap();
        assert_eq!(back.schema_version, 3);
        assert_eq!(back.smart_before.unwrap().percent_used, Some(2.0));
    }

    #[test]
    fn cycles_and_thread_cpu_time_are_separate_fields() {
        let w = WorkerInfo { cycles: Some(10), thread_cpu_ns: Some(99), ..Default::default() };
        let v = serde_json::to_value(&w).unwrap();
        assert_eq!(v["cycles"], 10);
        assert_eq!(v["thread_cpu_ns"], 99);
    }
}

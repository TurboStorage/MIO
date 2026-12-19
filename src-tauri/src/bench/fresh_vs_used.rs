//! Fresh vs used drive comparison: pairs two DriveProfileResult records (e.g. purged/trimmed_empty vs
//! filled_valid/dirty_steady), checks DriveState comparability, and computes deltas without hiding missing state.

use super::profile::DriveProfileResult;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetricDelta {
    pub metric: String,
    pub unit: String,
    pub fresh: Option<f64>,
    pub used: Option<f64>,
    pub delta: Option<f64>,
    pub ratio: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FreshVsUsedReport {
    pub fresh_label: String,
    pub used_label: String,
    pub fresh_state: String,
    pub used_state: String,
    pub comparable: bool,
    pub caveats: Vec<String>,
    pub metrics: Vec<MetricDelta>,
}

fn state_str(r: &DriveProfileResult) -> String {
    match r.drive_state.as_ref().map(|s| &s.drive_state) {
        Some(crate::manifest::Field::Known(v)) => v.clone(),
        _ => "unknown".into(),
    }
}

fn delta_row(metric: &str, unit: &str, fresh: Option<f64>, used: Option<f64>) -> MetricDelta {
    let delta = fresh.zip(used).map(|(f, u)| u - f);
    let ratio = fresh.zip(used).filter(|(f, _)| *f > 0.0).map(|(f, u)| u / f);
    MetricDelta { metric: metric.into(), unit: unit.into(), fresh, used, delta, ratio }
}

pub fn compare_fresh_vs_used(fresh: &DriveProfileResult, used: &DriveProfileResult) -> FreshVsUsedReport {
    let fs = state_str(fresh);
    let us = state_str(used);
    let mut caveats = Vec::new();
    let mut comparable = true;

    if let (Some(fi), Some(ui)) = (&fresh.identity, &used.identity) {
        if fi.serial != ui.serial && fi.model != ui.model {
            comparable = false;
            caveats.push(format!("Different drives compared: {} vs {}.", fi.model, ui.model));
        }
    }
    if fs == "unknown" || us == "unknown" {
        caveats.push("One or both runs have unrecorded drive state (state_unknown).".into());
    }
    let is_declared = |r: &DriveProfileResult| {
        matches!(
            r.drive_state.as_ref().map(|s| &s.drive_state),
            Some(crate::manifest::Field::Unknown(why)) if why.contains("declared")
        )
    };
    if is_declared(fresh) || is_declared(used) {
        caveats.push("One or both drive states were declared by the user rather than measured.".into());
    }

    let f1 = fresh.fills.first();
    let u1 = used.fills.first();
    let metrics = vec![
        delta_row("Fill 1 burst", "MB/s", f1.map(|f| f.burst_mbps), u1.map(|u| u.burst_mbps)),
        delta_row("Fill 1 median", "MB/s", f1.map(|f| f.median_mbps), u1.map(|u| u.median_mbps)),
        delta_row(
            "Post-drop sustained",
            "MB/s",
            f1.and_then(|f| f.tiers.last()).map(|t| t.median_mbps),
            u1.and_then(|u| u.tiers.last()).map(|t| t.median_mbps),
        ),
        delta_row("First drop", "GB", f1.and_then(|f| f.first_drop_gb), u1.and_then(|u| u.first_drop_gb)),
        delta_row("Peak temperature", "C", f1.and_then(|f| f.peak_temp_c), u1.and_then(|u| u.peak_temp_c)),
        delta_row(
            "QD1 4K read p99",
            "us",
            fresh.qd1_fill.as_ref().and_then(|q| q.post_drop.as_ref()).map(|s| s.p99_us),
            used.qd1_fill.as_ref().and_then(|q| q.post_drop.as_ref()).map(|s| s.p99_us),
        ),
    ];

    FreshVsUsedReport {
        fresh_label: fresh.label.clone(),
        used_label: used.label.clone(),
        fresh_state: fs,
        used_state: us,
        comparable,
        caveats,
        metrics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::profile::{FillSummary, ProfileConfig, Tier, TierKind, Transition};

    fn prof(label: &str, burst: f64, sust: f64, drop_gb: f64) -> DriveProfileResult {
        DriveProfileResult {
            schema: 3,
            label: label.into(),
            plan: None,
            fills: vec![FillSummary {
                fill: 1,
                seconds: 100.0,
                bytes: 100_000_000_000,
                median_mbps: sust,
                mean_mbps: sust,
                p1_mbps: sust * 0.8,
                p99_mbps: burst,
                frac_below_half_burst: 0.5,
                burst_mbps: burst,
                tiers: vec![
                    Tier { kind: TierKind::Initial, start_s: 0.0, end_s: 20.0, start_gb: 0.0, mean_mbps: burst, median_mbps: burst, temp_start_c: None, temp_end_c: None, temp_slope_c_per_min: None, settle_s: None },
                    Tier { kind: TierKind::Cliff, start_s: 20.0, end_s: 100.0, start_gb: drop_gb, mean_mbps: sust, median_mbps: sust, temp_start_c: None, temp_end_c: None, temp_slope_c_per_min: None, settle_s: None },
                ],
                first_drop_gb: Some(drop_gb),
                peak_temp_c: Some(55.0),
            }],
            recovery: Vec::new(),
            config: ProfileConfig::default(),
            comparison: None,
            working_window: None,
            transition: Transition { fill_switch_settle_s: None },
            byte_check: None,
            behavior_limits: Vec::new(),
            flags: Vec::new(),
            end_reason: "done".into(),
            samples: Vec::new(),
            identity: None,
            wear: None,
            trim: None,
            cleanup: None,
            health_before: None,
            health_after: None,
            interpretation: Vec::new(),
            planned_bytes: 0,
            partial_fill: false,
            drive_state: None,
            buffers_leaked: false,
            collector_ack: None,
            power_split: None,
            drop_thermals: Vec::new(),
            qd1_fill: None,
            probe_before: None,
            probe_after: None,
            probe_diff: None,
            raw_purge: None,
            settle: None,
        }
    }

    #[test]
    fn compares_fresh_and_used_with_unknown_state_caveat() {
        let f = prof("fresh", 6000.0, 1200.0, 120.0);
        let u = prof("used", 5800.0, 900.0, 40.0);
        let rep = compare_fresh_vs_used(&f, &u);
        assert!(rep.comparable);
        assert!(rep.caveats.iter().any(|c| c.contains("state_unknown")));
        let drop = rep.metrics.iter().find(|m| m.metric == "First drop").unwrap();
        assert_eq!(drop.delta, Some(-80.0));
    }

    /// The reports view's two commands read `drive_profile.json` files from disk: write fixture results as files and read
    /// them back through the same loaders (archive: `load_entries_from_paths` on a folder; fresh vs used: serde from the
    /// file, as `compare_fresh_vs_used` in lib.rs does). With `MAPIO_DP_FIXTURE_OUT` set, the files are also kept there for
    /// a check of the view in the app.
    #[test]
    fn drive_profile_fixture_files_feed_both_reports() {
        let base = crate::bench::test_root().join(format!("mapio-dp-fixtures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let archive = base.join("archive");
        std::fs::create_dir_all(&archive).unwrap();
        let drives = [prof("fresh", 6000.0, 1200.0, 120.0), prof("used", 5800.0, 900.0, 40.0), prof("third", 3000.0, 500.0, 60.0)];
        let mut written = Vec::new();
        for d in &drives {
            let p = archive.join(format!("{}.json", d.label));
            std::fs::write(&p, serde_json::to_string_pretty(d).unwrap()).unwrap();
            written.push(p);
        }
        let entries = crate::bench::archive_report::load_entries_from_paths(&[&archive]).unwrap();
        let rep = crate::bench::archive_report::summarize_archive(&entries);
        assert_eq!(rep.entry_count, 3);
        let burst = rep.metrics.iter().find(|m| m.metric == "Burst write").expect("burst metric");
        assert_eq!((burst.count, burst.min, burst.p50, burst.max), (3, 3000.0, 5800.0, 6000.0));
        let read = |p: &std::path::Path| -> DriveProfileResult { serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap() };
        let fvu = compare_fresh_vs_used(&read(&written[0]), &read(&written[1]));
        assert_eq!((fvu.fresh_label.as_str(), fvu.used_label.as_str()), ("fresh", "used"));
        assert_eq!(fvu.metrics.iter().find(|m| m.metric == "First drop").unwrap().delta, Some(-80.0));
        if let Some(out) = std::env::var_os("MAPIO_DP_FIXTURE_OUT").map(std::path::PathBuf::from).filter(|p| p.is_absolute()) {
            std::fs::create_dir_all(&out).unwrap();
            for p in &written { std::fs::copy(p, out.join(p.file_name().unwrap())).unwrap(); }
            // The two commands' answers for these files, beside the folder (not in it: the archive reads every .json there).
            let reports = out.with_file_name(format!("{}-reports", out.file_name().unwrap().to_string_lossy()));
            std::fs::create_dir_all(&reports).unwrap();
            std::fs::write(reports.join("archive_percentile_report.json"), serde_json::to_string_pretty(&rep).unwrap()).unwrap();
            std::fs::write(reports.join("compare_fresh_vs_used.json"), serde_json::to_string_pretty(&fvu).unwrap()).unwrap();
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}

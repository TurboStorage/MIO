//! Archive percentile report (no device I/O): summarizes saved Drive profile JSONs into cross-drive
//! percentile distributions (p10, p25, p50, p75, p90, p95, p99) for burst speed, post-drop sustained speed,
//! first-drop GB, cache recovery %, peak temperature, QD1 read latency, and MB/s per watt.

use super::profile::DriveProfileResult;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArchiveEntry {
    pub label: String,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub capacity_gb: Option<f64>,
    pub burst_mbps: Option<f64>,
    pub sustained_mbps: Option<f64>,
    pub first_drop_gb: Option<f64>,
    pub first_drop_pct: Option<f64>,
    pub recovery_30s_pct: Option<f64>,
    pub recovery_30m_pct: Option<f64>,
    pub peak_temp_c: Option<f64>,
    pub qd1_read_p50_us: Option<f64>,
    pub qd1_read_p99_us: Option<f64>,
    pub mbps_per_watt_pre: Option<f64>,
    pub mbps_per_watt_post: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PercentileSummary {
    pub metric: String,
    pub unit: String,
    pub count: usize,
    pub min: f64,
    pub p10: f64,
    pub p25: f64,
    pub p50: f64,
    pub p75: f64,
    pub p90: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArchiveReport {
    pub entry_count: usize,
    pub entries: Vec<ArchiveEntry>,
    pub metrics: Vec<PercentileSummary>,
}

pub fn entry_from_profile(r: &DriveProfileResult) -> ArchiveEntry {
    let f1 = r.fills.first();
    let cap_gb = r.identity.as_ref().map(|i| i.size_bytes as f64 / 1e9);
    let burst = f1.map(|f| f.burst_mbps).filter(|v| *v > 0.0);
    let sustained = f1.and_then(|f| f.tiers.last()).map(|t| t.median_mbps).filter(|v| *v > 0.0);
    let drop_gb = f1.and_then(|f| f.first_drop_gb);
    let drop_pct = drop_gb.zip(cap_gb).filter(|(_, c)| *c > 0.0).map(|(g, c)| 100.0 * g / c);
    let rec_at = |idle_s: u32| -> Option<f64> {
        r.recovery
            .iter()
            .find(|b| b.idle_s == idle_s)
            .and_then(|b| b.start_vs_fill)
            .map(|v| v * 100.0)
    };
    let peak_temp = r
        .fills
        .iter()
        .filter_map(|f| f.peak_temp_c)
        .fold(None::<f64>, |acc, t| Some(acc.map_or(t, |a| a.max(t))));
    let qd1_p50 = r.qd1_fill.as_ref().and_then(|q| q.post_drop.as_ref().or(q.pre_drop.as_ref())).map(|s| s.p50_us);
    let qd1_p99 = r.qd1_fill.as_ref().and_then(|q| q.post_drop.as_ref().or(q.pre_drop.as_ref())).map(|s| s.p99_us);
    let pw_pre = r.power_split.as_ref().and_then(|p| p.pre_drop_mbps_per_watt);
    let pw_post = r.power_split.as_ref().and_then(|p| p.post_drop_mbps_per_watt);
    ArchiveEntry {
        label: r.label.clone(),
        model: r.identity.as_ref().map(|i| i.model.clone()),
        serial: r.identity.as_ref().map(|i| i.serial.clone()),
        capacity_gb: cap_gb,
        burst_mbps: burst,
        sustained_mbps: sustained,
        first_drop_gb: drop_gb,
        first_drop_pct: drop_pct,
        recovery_30s_pct: rec_at(30),
        recovery_30m_pct: rec_at(1800),
        peak_temp_c: peak_temp,
        qd1_read_p50_us: qd1_p50,
        qd1_read_p99_us: qd1_p99,
        mbps_per_watt_pre: pw_pre,
        mbps_per_watt_post: pw_post,
    }
}

fn interp(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = (p.clamp(0.0, 100.0) / 100.0) * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - lo as f64;
    sorted[lo] + frac * (sorted[hi] - sorted[lo])
}

fn summarize_metric(metric: &str, unit: &str, vals: impl Iterator<Item = Option<f64>>) -> Option<PercentileSummary> {
    let mut v: Vec<f64> = vals.flatten().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    Some(PercentileSummary {
        metric: metric.into(),
        unit: unit.into(),
        count: v.len(),
        min: v[0],
        p10: interp(&v, 10.0),
        p25: interp(&v, 25.0),
        p50: interp(&v, 50.0),
        p75: interp(&v, 75.0),
        p90: interp(&v, 90.0),
        p95: interp(&v, 95.0),
        p99: interp(&v, 99.0),
        max: *v.last().unwrap(),
    })
}

pub fn summarize_archive(entries: &[ArchiveEntry]) -> ArchiveReport {
    let mut metrics = Vec::new();
    let mut push = |name: &str, unit: &str, f: fn(&ArchiveEntry) -> Option<f64>| {
        if let Some(m) = summarize_metric(name, unit, entries.iter().map(f)) {
            metrics.push(m);
        }
    };
    push("Burst write", "MB/s", |e| e.burst_mbps);
    push("Post-drop sustained write", "MB/s", |e| e.sustained_mbps);
    push("First drop", "GB", |e| e.first_drop_gb);
    push("First drop (% of capacity)", "%", |e| e.first_drop_pct);
    push("Recovery after 30 s idle", "% of fill 1", |e| e.recovery_30s_pct);
    push("Recovery after 30 min idle", "% of fill 1", |e| e.recovery_30m_pct);
    push("Peak temperature", "C", |e| e.peak_temp_c);
    push("QD1 4K read latency p50", "us", |e| e.qd1_read_p50_us);
    push("QD1 4K read latency p99", "us", |e| e.qd1_read_p99_us);
    push("Pre-drop efficiency", "MB/s/W", |e| e.mbps_per_watt_pre);
    push("Post-drop efficiency", "MB/s/W", |e| e.mbps_per_watt_post);
    ArchiveReport {
        entry_count: entries.len(),
        entries: entries.to_vec(),
        metrics,
    }
}

pub fn load_entries_from_paths(paths: &[impl AsRef<Path>]) -> Result<Vec<ArchiveEntry>, String> {
    let mut files = Vec::new();
    for p in paths {
        let path = p.as_ref();
        if path.is_dir() {
            let rd = std::fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))?;
            for ent in rd.flatten() {
                let ep = ent.path();
                if ep.is_file() && ep.extension().and_then(|s| s.to_str()) == Some("json") {
                    files.push(ep);
                }
            }
        } else if path.is_file() {
            files.push(path.to_path_buf());
        } else {
            return Err(format!("archive path not found: {}", path.display()));
        }
    }
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let text = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        let r: DriveProfileResult = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", f.display()))?;
        out.push(entry_from_profile(&r));
    }
    Ok(out)
}

pub fn to_markdown(report: &ArchiveReport) -> String {
    let mut s = format!("# Archive Percentile Report ({} runs)\n\n", report.entry_count);
    if report.metrics.is_empty() {
        s.push_str("No metrics available.\n");
        return s;
    }
    s.push_str("| Metric | Unit | N | Min | p10 | p25 | p50 | p75 | p90 | p95 | p99 | Max |\n|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n");
    for m in &report.metrics {
        s.push_str(&format!(
            "| {} | {} | {} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} |\n",
            m.metric, m.unit, m.count, m.min, m.p10, m.p25, m.p50, m.p75, m.p90, m.p95, m.p99, m.max
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::profile::{FillSummary, ProfileConfig, Tier, TierKind, Transition};

    fn entry(burst: f64, sust: f64, drop_gb: f64) -> ArchiveEntry {
        ArchiveEntry {
            label: format!("d-{burst}"),
            model: Some("Test SSD".into()),
            serial: Some("S1".into()),
            capacity_gb: Some(1000.0),
            burst_mbps: Some(burst),
            sustained_mbps: Some(sust),
            first_drop_gb: Some(drop_gb),
            first_drop_pct: Some(drop_gb / 10.0),
            recovery_30s_pct: Some(50.0),
            recovery_30m_pct: Some(75.0),
            peak_temp_c: Some(60.0),
            qd1_read_p50_us: None,
            qd1_read_p99_us: None,
            mbps_per_watt_pre: None,
            mbps_per_watt_post: None,
        }
    }

    #[test]
    fn percentiles_interpolate_cleanly_with_no_io() {
        let entries = vec![entry(1000.0, 100.0, 50.0), entry(3000.0, 300.0, 150.0), entry(5000.0, 500.0, 250.0)];
        let rep = summarize_archive(&entries);
        assert_eq!(rep.entry_count, 3);
        let b = rep.metrics.iter().find(|m| m.metric == "Burst write").unwrap();
        assert_eq!(b.count, 3);
        assert_eq!(b.min, 1000.0);
        assert_eq!(b.p50, 3000.0);
        assert_eq!(b.max, 5000.0);
        assert!(to_markdown(&rep).contains("Burst write"));
    }

    #[test]
    fn extracts_metrics_from_drive_profile_result() {
        let mut r = DriveProfileResult {
            schema: 3,
            label: "profile".into(),
            plan: None,
            fills: vec![FillSummary {
                fill: 1,
                seconds: 100.0,
                bytes: 100_000_000_000,
                median_mbps: 1000.0,
                mean_mbps: 1000.0,
                p1_mbps: 500.0,
                p99_mbps: 5000.0,
                frac_below_half_burst: 0.5,
                burst_mbps: 5000.0,
                tiers: vec![
                    Tier { kind: TierKind::Initial, start_s: 0.0, end_s: 20.0, start_gb: 0.0, mean_mbps: 5000.0, median_mbps: 5000.0, temp_start_c: Some(35.0), temp_end_c: Some(50.0), temp_slope_c_per_min: Some(45.0), settle_s: None },
                    Tier { kind: TierKind::Cliff, start_s: 20.0, end_s: 100.0, start_gb: 100.0, mean_mbps: 800.0, median_mbps: 800.0, temp_start_c: Some(50.0), temp_end_c: Some(58.0), temp_slope_c_per_min: Some(6.0), settle_s: None },
                ],
                first_drop_gb: Some(100.0),
                peak_temp_c: Some(58.0),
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
        };
        let e = entry_from_profile(&r);
        assert_eq!(e.burst_mbps, Some(5000.0));
        assert_eq!(e.sustained_mbps, Some(800.0));
        assert_eq!(e.first_drop_gb, Some(100.0));
        assert_eq!(e.peak_temp_c, Some(58.0));
        r.fills.clear();
        assert_eq!(entry_from_profile(&r).burst_mbps, None);
    }
}

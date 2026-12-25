//! What the app does while nobody can see its window (minimized, or closed to the tray).
//!
//! In the background nothing is drawn, and readings that only feed the screen are taken every `SLOW`. What must go on
//! keeps its pace: file and disk history, write-burst alerts, memory and graphics alerts (`evaluate`, once a second) and
//! a workload recording started in the Disks view. A running benchmark is never slowed: the app does not count as in the
//! background while one runs.

use serde::Deserialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Duration;

/// Pace of the readings that only feed the screen, while the window cannot be seen.
pub const SLOW: Duration = Duration::from_secs(10);

static HIDDEN: AtomicBool = AtomicBool::new(false);
static RECORDING: AtomicBool = AtomicBool::new(false);
static ALERTS: Mutex<Option<AlertCfg>> = Mutex::new(None);

/// True while the window cannot be seen and nothing else needs the page (a running benchmark, Cell in its own window).
pub fn active() -> bool {
    HIDDEN.load(Relaxed)
}

pub fn set(on: bool) {
    HIDDEN.store(on, Relaxed);
}

/// True while the Disks view records a workload: its disk readings must keep coming every second.
pub fn recording() -> bool {
    RECORDING.load(Relaxed)
}

/// Told by the page: whether a workload is being recorded, and the memory and graphics alert limits.
pub fn set_needs(recording: bool, alerts: AlertCfg) {
    RECORDING.store(recording, Relaxed);
    *ALERTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(alerts);
}

/// The alert limits (the page's defaults until it has sent its own).
pub fn alerts() -> AlertCfg {
    ALERTS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

/// Limits of the memory and graphics alerts, as the page stores them (src/sysPrefs.ts). 0 switches one off.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AlertCfg {
    pub enabled: bool,
    pub ram_pct: f64,
    pub vram_pct: f64,
    pub gpu_temp_c: f64,
    pub proc_growth_mb: f64,
}

impl Default for AlertCfg {
    fn default() -> Self {
        AlertCfg { enabled: true, ram_pct: 90.0, vram_pct: 90.0, gpu_temp_c: 85.0, proc_growth_mb: 512.0 }
    }
}

/// One second of the readings the alerts judge.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Reading {
    /// Unix time, ms.
    pub t: u64,
    pub ram_used: u64,
    pub ram_total: u64,
    pub gpus: Vec<GpuReading>,
    /// Memory in use per program name.
    pub procs: HashMap<String, u64>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct GpuReading {
    pub luid: String,
    pub name: String,
    pub used: u64,
    pub total: u64,
    pub temp_c: Option<f64>,
}

#[derive(serde::Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ActiveAlert {
    pub id: String,
    pub text: String,
}

/// Bytes as the page writes them (`fmtBytes` in src/format.ts).
fn fmt_bytes(b: f64) -> String {
    if !b.is_finite() || b <= 0.0 {
        return "0 B".into();
    }
    let units = ["B", "KB", "MB", "GB", "TB", "PB"];
    let (mut v, mut i) = (b, 0);
    while v >= 1000.0 && i < units.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if v >= 100.0 || i == 0 { format!("{v:.0} {}", units[i]) } else { format!("{v:.1} {}", units[i]) }
}

/// The alerts active at the last of `readings` (oldest first): the same rules and wording as `evaluateSysAlerts` in
/// src/sysPrefs.ts, which judges them while the window is open. Both are tested on scripts/checks/fixtures/sys-alerts.json.
pub fn evaluate(readings: &[Reading], cfg: &AlertCfg) -> Vec<ActiveAlert> {
    let Some(last) = readings.last().filter(|_| cfg.enabled) else { return Vec::new() };
    let mut out = Vec::new();
    let mut add = |id: String, text: String| out.push(ActiveAlert { id, text });
    if cfg.ram_pct > 0.0 && last.ram_total > 0 {
        let pct = last.ram_used as f64 / last.ram_total as f64 * 100.0;
        if pct >= cfg.ram_pct {
            add("ram".into(), format!("RAM at {pct:.0}% ({} / {})", fmt_bytes(last.ram_used as f64), fmt_bytes(last.ram_total as f64)));
        }
    }
    for g in &last.gpus {
        if cfg.vram_pct > 0.0 && g.total > 0 {
            let pct = g.used as f64 / g.total as f64 * 100.0;
            if pct >= cfg.vram_pct {
                add(format!("vram:{}", g.luid), format!("{} VRAM at {pct:.0}% ({} / {})", g.name, fmt_bytes(g.used as f64), fmt_bytes(g.total as f64)));
            }
        }
        if let Some(t) = g.temp_c.filter(|t| cfg.gpu_temp_c > 0.0 && *t >= cfg.gpu_temp_c) {
            add(format!("temp:{}", g.luid), format!("{} temperature {t:.0}°C (limit {}°C)", g.name, cfg.gpu_temp_c));
        }
    }
    if cfg.proc_growth_mb > 0.0 {
        let then = last.t.saturating_sub(60_000);
        if let Some(old) = readings[..readings.len() - 1].iter().rev().find(|r| r.t <= then) {
            let limit = cfg.proc_growth_mb * 1024.0 * 1024.0;
            let worst = last
                .procs
                .iter()
                .filter_map(|(n, ws)| old.procs.get(n).filter(|p| **p > 0).map(|p| (n, *ws as f64 - *p as f64)))
                .filter(|(_, d)| *d >= limit)
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)));
            if let Some((name, d)) = worst {
                add(format!("growth:{name}"), format!("{name} grew +{} in the last minute", fmt_bytes(d)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Case {
        name: String,
        cfg: AlertCfg,
        readings: Vec<Reading>,
        want: Vec<ActiveAlert>,
    }

    #[test]
    fn alerts_match_the_shared_cases() {
        let cases: Vec<Case> = serde_json::from_str(include_str!("../../scripts/checks/fixtures/sys-alerts.json")).unwrap();
        assert!(cases.len() >= 8);
        for c in cases {
            assert_eq!(evaluate(&c.readings, &c.cfg), c.want, "{}", c.name);
        }
    }

    #[test]
    fn the_page_settings_are_read_as_stored() {
        let c: AlertCfg = serde_json::from_str(r#"{"enabled":false,"toast":true,"ramPct":80,"vramPct":0,"gpuTempC":70,"procGrowthMb":256}"#).unwrap();
        assert_eq!(c, AlertCfg { enabled: false, ram_pct: 80.0, vram_pct: 0.0, gpu_temp_c: 70.0, proc_growth_mb: 256.0 });
    }
}

//! Phase classifier for a test's throughput series (bytes per second, one point per `bin_ms`).
//!
//! A consumer SSD does not run at one speed: it writes into a fast cache first, drops to a slower rate when the cache
//! is full, and stalls or oscillates while it moves data around internally. The series MapIO already records shows
//! that as levels. This module cuts the series into levels and names what they look like. It can only describe the
//! shape of the throughput; it cannot prove the cause (the drive's firmware is not visible from here), so the notes
//! say "consistent with", and the other influences (temperature, host CPU, the queue depth the device really saw)
//! are reported by their own fields in the result.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PhaseKind {
    /// Within 75% of the fastest level of the test.
    #[default]
    Fast,
    /// Steady, between 10% and 75% of the fastest level.
    Reduced,
    /// Under 10% of the fastest level.
    Stalled,
    /// Rate swings wildly inside the phase (coefficient of variation over 0.6).
    Erratic,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Phase {
    pub start_s: f64,
    pub end_s: f64,
    pub mbps: f64,
    pub bytes: u64,
    pub kind: PhaseKind,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// Too short or empty to judge.
    #[default]
    Unknown,
    /// One level the whole way.
    Steady,
    /// Fast first, then a lower level (consistent with a write cache filling).
    FastThenDrop,
    /// Slow first, then fast (consistent with the drive finishing internal work before the test, or a cache refilling).
    SlowThenFast,
    /// Two or more switches between levels (consistent with periodic garbage collection or thermal throttling).
    Alternating,
    /// One erratic level.
    Erratic,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct PhaseReport {
    pub phases: Vec<Phase>,
    pub shape: Shape,
    /// Bytes moved in the leading fast phase when the shape is `FastThenDrop` (the size of the fast cache, as seen).
    pub fast_bytes: Option<u64>,
    /// Second at which the leading fast phase ended (`FastThenDrop`).
    pub drop_at_s: Option<f64>,
    /// Time-weighted speed of everything after the leading fast phase (`FastThenDrop`).
    pub after_mbps: Option<f64>,
    /// Share of the time spent in stalled or erratic phases, percent.
    pub unstable_pct: f64,
    /// Plain-language findings, each hedged ("consistent with"), for the report.
    pub notes: Vec<String>,
}

const MIN_BINS: usize = 10; // under one second at 100 ms: no judgement
const JUMP: f64 = 0.40; // a bin this far (relative) from the running level counts toward a new phase
const CONFIRM: usize = 3; // consecutive bins needed to start a new phase
const MIN_PHASE_BINS: usize = 3; // shorter phases merge into the previous one

fn mean(v: &[f64]) -> f64 { if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 } }

fn median3(v: &[f64]) -> Vec<f64> {
    (0..v.len()).map(|i| {
        let lo = i.saturating_sub(1);
        let hi = (i + 1).min(v.len() - 1);
        let mut w: Vec<f64> = v[lo..=hi].to_vec();
        w.sort_by(|a, b| a.partial_cmp(b).unwrap());
        w[w.len() / 2]
    }).collect()
}

/// Cut the series into phases. `series` is bytes per second per bin; `bin_ms` the bin width.
pub fn classify(series: &[f64], bin_ms: u64) -> PhaseReport {
    let raw: Vec<f64> = series.iter().map(|v| if v.is_finite() && *v > 0.0 { *v } else { 0.0 }).collect();
    let mut report = PhaseReport::default();
    if raw.len() < MIN_BINS || bin_ms == 0 { return report; }
    let bin_s = bin_ms as f64 / 1000.0;
    let smooth = median3(&raw);
    let top = smooth.iter().cloned().fold(0.0_f64, f64::max);
    if top <= 0.0 { return report; }
    let floor = top * 0.05;

    // 1. Boundaries: a new phase starts when CONFIRM consecutive smoothed bins sit more than JUMP away from the level
    //    of the phase so far.
    let mut starts = vec![0usize];
    let mut level_sum = smooth[0];
    let mut level_n = 1usize;
    let mut i = 1;
    while i < smooth.len() {
        let level = level_sum / level_n as f64;
        let far = |x: f64| (x - level).abs() > JUMP * level.max(floor);
        if far(smooth[i]) && i + CONFIRM <= smooth.len() && (i..i + CONFIRM).all(|k| far(smooth[k])) {
            starts.push(i);
            level_sum = smooth[i];
            level_n = 1;
        } else {
            level_sum += smooth[i];
            level_n += 1;
        }
        i += 1;
    }
    // 2. Merge phases shorter than MIN_PHASE_BINS into their predecessor (a lone spike is not a phase).
    let mut bounds: Vec<(usize, usize)> = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let e = starts.get(k + 1).copied().unwrap_or(raw.len());
        match bounds.last_mut() {
            Some(prev) if e - s < MIN_PHASE_BINS => prev.1 = e,
            _ => bounds.push((s, e)),
        }
    }
    // 3. Measure and classify.
    let seg_mean: Vec<f64> = bounds.iter().map(|&(s, e)| mean(&raw[s..e])).collect();
    let peak = bounds.iter().zip(&seg_mean).filter(|((s, e), _)| e - s >= 5).map(|(_, m)| *m).fold(0.0_f64, f64::max)
        .max(if bounds.iter().all(|(s, e)| e - s < 5) { seg_mean.iter().cloned().fold(0.0, f64::max) } else { 0.0 });
    if peak <= 0.0 { return report; }
    for (&(s, e), &m) in bounds.iter().zip(&seg_mean) {
        let sd = (raw[s..e].iter().map(|x| (x - m).powi(2)).sum::<f64>() / (e - s) as f64).sqrt();
        let cv = if m > 0.0 { sd / m } else { 0.0 };
        let ratio = m / peak;
        let kind = if ratio < 0.10 { PhaseKind::Stalled } else if cv > 0.6 { PhaseKind::Erratic } else if ratio >= 0.75 { PhaseKind::Fast } else { PhaseKind::Reduced };
        report.phases.push(Phase { start_s: s as f64 * bin_s, end_s: e as f64 * bin_s, mbps: m / 1e6, bytes: (raw[s..e].iter().sum::<f64>() * bin_s) as u64, kind });
    }
    // Adjacent phases of one kind are one phase to a reader (e.g. two Fast pieces split by a dip).
    let mut merged: Vec<Phase> = Vec::new();
    for p in report.phases.drain(..) {
        match merged.last_mut() {
            Some(prev) if prev.kind == p.kind => {
                let (t0, t1) = (prev.end_s - prev.start_s, p.end_s - p.start_s);
                prev.mbps = (prev.mbps * t0 + p.mbps * t1) / (t0 + t1);
                prev.end_s = p.end_s;
                prev.bytes += p.bytes;
            }
            _ => merged.push(p),
        }
    }
    report.phases = merged;
    let total_s = report.phases.last().map(|p| p.end_s).unwrap_or(0.0);
    let unstable_s: f64 = report.phases.iter().filter(|p| matches!(p.kind, PhaseKind::Stalled | PhaseKind::Erratic)).map(|p| p.end_s - p.start_s).sum();
    report.unstable_pct = if total_s > 0.0 { unstable_s / total_s * 100.0 } else { 0.0 };

    // 4. Shape and notes.
    let ph = &report.phases;
    let first = ph[0].kind;
    let slow = |k: PhaseKind| k != PhaseKind::Fast;
    report.shape = if ph.len() == 1 {
        if first == PhaseKind::Erratic { Shape::Erratic } else { Shape::Steady }
    } else if ph.len() >= 4 || (ph.len() == 3 && first == ph[2].kind) {
        Shape::Alternating
    } else if first == PhaseKind::Fast && ph[1..].iter().all(|p| slow(p.kind)) {
        Shape::FastThenDrop
    } else if slow(first) && ph[1..].iter().any(|p| p.kind == PhaseKind::Fast) {
        Shape::SlowThenFast
    } else {
        Shape::Alternating
    };
    match report.shape {
        Shape::FastThenDrop => {
            let lead = &ph[0];
            let after_t: f64 = ph[1..].iter().map(|p| p.end_s - p.start_s).sum();
            let after = ph[1..].iter().map(|p| p.mbps * (p.end_s - p.start_s)).sum::<f64>() / after_t.max(f64::MIN_POSITIVE);
            report.fast_bytes = Some(lead.bytes);
            report.drop_at_s = Some(lead.end_s);
            report.after_mbps = Some(after);
            report.notes.push(format!("Ran at {:.0} MB/s for {:.1} s ({:.1} GB), then dropped to {:.0} MB/s ({:.1}x slower): consistent with the drive's fast write cache filling.", lead.mbps, lead.end_s, lead.bytes as f64 / 1e9, after, lead.mbps / after.max(0.001)));
        }
        Shape::SlowThenFast => {
            let slow_t: f64 = ph.iter().take_while(|p| slow(p.kind)).map(|p| p.end_s - p.start_s).sum();
            report.notes.push(format!("Started slow for {:.1} s, then reached {:.0} MB/s: consistent with the drive finishing internal work (garbage collection or cache folding) that began before the test.", slow_t, ph.iter().map(|p| p.mbps).fold(0.0, f64::max)));
        }
        Shape::Alternating => report.notes.push(format!("Switched between fast and slow levels {} times: consistent with periodic garbage collection or thermal throttling; check the drive temperature.", ph.len() - 1)),
        Shape::Erratic => report.notes.push("Throughput swings widely with no steady level: consistent with garbage collection, or interference from other work on the machine.".into()),
        Shape::Steady | Shape::Unknown => {}
    }
    if report.unstable_pct >= 20.0 && report.shape != Shape::Erratic {
        report.notes.push(format!("{:.0}% of the time was spent stalled or erratic.", report.unstable_pct));
    }
    report
}

/// Add a note about the drive temperature when it could explain a slowdown. Called by the bench with the readings it
/// took before and after the test; `None` means the platform could not read them.
pub fn add_temperature_note(report: &mut PhaseReport, start: Option<f64>, end: Option<f64>) {
    let Some(end) = end else { return };
    let changed = report.shape != Shape::Steady && report.shape != Shape::Unknown;
    if end >= 70.0 {
        report.notes.push(format!("The drive reported {end:.0} C at the end of the test; many drives slow themselves down above about 70 C."));
    } else if changed && start.is_some_and(|s| end - s >= 10.0) {
        report.notes.push(format!("The drive warmed from {:.0} C to {end:.0} C during the test; thermal throttling is possible but not likely below 70 C.", start.unwrap()));
    } else if changed {
        report.notes.push(format!("The drive was at {end:.0} C, so heat is unlikely to explain the change."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(rate: f64, n: usize) -> Vec<f64> { (0..n).map(|i| rate * (1.0 + 0.02 * ((i % 5) as f64 - 2.0) / 2.0)).collect() }

    #[test]
    fn too_short_or_empty_is_unknown() {
        assert_eq!(classify(&[], 100).shape, Shape::Unknown);
        assert_eq!(classify(&[1e9; 5], 100).shape, Shape::Unknown);
        assert_eq!(classify(&[0.0; 30], 100).shape, Shape::Unknown);
        assert_eq!(classify(&[1e9; 30], 0).shape, Shape::Unknown);
        assert_eq!(classify(&[f64::NAN; 30], 100).shape, Shape::Unknown);
    }

    #[test]
    fn steady_is_one_fast_phase() {
        let r = classify(&flat(6e9, 50), 100);
        assert_eq!(r.shape, Shape::Steady);
        assert_eq!(r.phases.len(), 1);
        assert_eq!(r.phases[0].kind, PhaseKind::Fast);
        assert!(r.unstable_pct < 1.0 && r.notes.is_empty());
    }

    #[test]
    fn fast_then_drop_reports_the_cache_size_and_the_slower_rate() {
        let mut s = flat(6e9, 16);
        s.extend(flat(1.2e9, 34));
        let r = classify(&s, 100);
        assert_eq!(r.shape, Shape::FastThenDrop);
        assert_eq!(r.phases.len(), 2);
        let gb = r.fast_bytes.unwrap() as f64 / 1e9;
        assert!((gb - 9.6).abs() < 0.6, "fast phase moved about 9.6 GB, got {gb}");
        assert!((r.drop_at_s.unwrap() - 1.6).abs() < 0.2);
        assert!((r.after_mbps.unwrap() - 1200.0).abs() < 100.0);
        assert!(r.notes[0].contains("consistent with"));
    }

    #[test]
    fn real_linux_series_slow_then_fast() {
        // Historical sequential-write series: about 3.4 s at 30-100 MB/s, a short climb, then 6 GB/s.
        let s = vec![52428800.0, 73400320.0, 41943040.0, 83886080.0, 73400320.0, 62914560.0, 31457280.0, 94371840.0, 73400320.0, 62914560.0,
            62914560.0, 73400320.0, 73400320.0, 62914560.0, 62914560.0, 10485760.0, 136314880.0, 62914560.0, 83886080.0, 73400320.0, 52428800.0,
            104857600.0, 83886080.0, 83886080.0, 73400320.0, 83886080.0, 94371840.0, 83886080.0, 83886080.0, 94371840.0, 73400320.0, 104857600.0,
            94371840.0, 828375040.0, 828375040.0, 807403520.0, 754974720.0, 2642411520.0, 4791992320.0, 5725224960.0, 6280970240.0, 5987368960.0,
            5892997120.0, 6270484480.0, 5861539840.0, 6102712320.0, 5903482880.0, 6259998720.0, 5819596800.0, 6092226560.0];
        let r = classify(&s, 100);
        assert_eq!(r.shape, Shape::SlowThenFast, "{:?}", r.phases);
        assert_eq!(r.phases[0].kind, PhaseKind::Stalled);
        assert!(r.phases[0].end_s > 3.0 && r.phases[0].end_s < 3.6, "{:?}", r.phases[0]);
        assert_eq!(r.phases.last().unwrap().kind, PhaseKind::Fast);
        assert!(r.unstable_pct > 50.0);
        assert!(r.notes[0].contains("consistent with"));
    }

    #[test]
    fn repeated_switches_are_alternating() {
        let mut s = Vec::new();
        for _ in 0..3 { s.extend(flat(5e9, 12)); s.extend(flat(0.8e9, 12)); }
        let r = classify(&s, 100);
        assert_eq!(r.shape, Shape::Alternating, "{:?}", r.phases);
        assert!(r.phases.len() >= 5);
    }

    #[test]
    fn wild_swings_are_erratic() {
        let s: Vec<f64> = (0..60).map(|i| if i % 2 == 0 { 6e9 } else { 0.2e9 }).collect();
        let r = classify(&s, 100);
        assert_eq!(r.shape, Shape::Erratic, "{:?}", r.phases);
        assert!(r.unstable_pct > 90.0);
    }

    #[test]
    fn a_single_spike_does_not_split_a_steady_run() {
        let mut s = flat(4e9, 50);
        s[20] = 0.0;
        let r = classify(&s, 100);
        assert_eq!(r.shape, Shape::Steady, "{:?}", r.phases);
    }

    #[test]
    fn json_round_trip_keeps_the_report() {
        let mut s = flat(6e9, 16);
        s.extend(flat(1.2e9, 34));
        let r = classify(&s, 100);
        let back: PhaseReport = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn temperature_notes_only_when_they_matter() {
        let mut steady = classify(&flat(6e9, 50), 100);
        add_temperature_note(&mut steady, Some(40.0), Some(75.0));
        assert!(steady.notes.iter().any(|n| n.contains("75 C")), "a hot drive is always mentioned");
        let mut s = flat(6e9, 16);
        s.extend(flat(1.2e9, 34));
        let mut drop = classify(&s, 100);
        let before = drop.notes.len();
        add_temperature_note(&mut drop, Some(35.0), Some(38.0));
        assert!(drop.notes[before].contains("unlikely"));
        let mut warm = classify(&s, 100);
        add_temperature_note(&mut warm, Some(40.0), Some(55.0));
        assert!(warm.notes.last().unwrap().contains("warmed"));
        let mut none = classify(&s, 100);
        let n = none.notes.len();
        add_temperature_note(&mut none, None, None);
        assert_eq!(none.notes.len(), n, "no reading, no note");
    }
}

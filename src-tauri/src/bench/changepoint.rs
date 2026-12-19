//! Changepoints in a per-second throughput series (MASTER-PLAN 5.9; TRIM-AND-RECOVERY-METHOD 3.3, G2).
//!
//! Two detectors, both pure:
//! - `first_sustained_drop`: the method's G2 rule. Baseline = median of the first 10 s; the drop is the first second
//!   that starts 10 consecutive seconds below 60% of that baseline. This is the SLC-cache exhaustion point that the G2
//!   stop ("drop plus 120 s") is measured from, and `bytes_before` is the cache size as seen in this run.
//! - `level_shifts`: every abrupt level change of at least 15% in either direction, relative to the level before
//!   (binary segmentation on the mean, each split kept only when the medians of the 10 s on each side, and of the two
//!   whole segments, differ by 15%).
//! - A drop inside the first 10 s is looked for first, against the median of the seconds before it (`early_baseline`).
//!   The local test rejects slow drift and the medians reject one-sample dips. A step inside a segment whose best split
//!   is rejected (for example a small step inside a long drift) is not looked for further.
//!
//! Accuracy on the synthetic series in the tests: a clean step is found at the exact second; a step under +-10%
//! uniform noise within 2 samples. Neither detector names a cause (cache, garbage collection, heat): the series alone
//! cannot tell them apart.

use serde::{Deserialize, Serialize};

/// Seconds of baseline and of a sustained run (G2 rule), and the shortest segment `level_shifts` accepts.
pub const RUN_S: usize = 10;
/// G2 rule: a drop is below this share of the first-10 s median.
pub const DROP_FRACTION: f64 = 0.6;
/// `level_shifts`: smallest relative change between levels that counts.
pub const MIN_SHIFT: f64 = 0.15;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Changepoint {
    /// Second (from the start of the measured part) at which the new level starts.
    pub at_s: u32,
    /// Median bytes per second of the segment before and after.
    pub before_bps: f64,
    pub after_bps: f64,
    /// Bytes moved before `at_s`.
    pub bytes_before: u64,
    /// G2 rule only: the drop came inside the first 10 s, so its baseline includes low seconds or is the median of
    /// the 3 to 9 seconds before it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub early_baseline: bool,
}

/// Whole seconds of a 100 ms bin series (bytes per bin) as bytes per second; a partial last second is dropped.
pub fn per_second(bins: &[u64], bins_per_s: usize) -> Vec<f64> {
    if bins_per_s == 0 {
        return Vec::new();
    }
    bins.chunks_exact(bins_per_s).map(|c| c.iter().sum::<u64>() as f64).collect()
}

fn median(v: &[f64]) -> f64 {
    let mut s: Vec<f64> = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = s.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    }
}

fn bytes_upto(s: &[f64], at: usize) -> u64 {
    s[..at.min(s.len())].iter().map(|v| v.max(0.0)).sum::<f64>().round() as u64
}

/// The G2 rule (see the module note). None when the series is shorter than 20 s, the baseline is not positive, or no
/// 10 s run below 60% exists. Samples are bytes per second, one per second.
pub fn first_sustained_drop(s: &[f64]) -> Option<Changepoint> {
    if s.len() < 2 * RUN_S {
        return None;
    }
    // both candidates are computed and the earlier one wins, so a deeper later drop cannot hide an early one.
    let main = main_rule(s);
    let early = early_rule(s);
    match (main, early) {
        (Some(m), Some(e)) => Some(if e.at_s < m.at_s { e } else { m }),
        (m, e) => m.or(e),
    }
}

/// The 10 s-baseline rule, a run that began inside the first 10 s walked back to its own first second.
fn main_rule(s: &[f64]) -> Option<Changepoint> {
    let base = median(&s[..RUN_S]);
    if base > 0.0 {
        let lim = base * DROP_FRACTION;
        let mut run = 0usize;
        for (i, v) in s.iter().enumerate().skip(RUN_S) {
            if *v < lim {
                run += 1;
                if run == RUN_S {
                    let end = i;
                    let mut at = i + 1 - RUN_S;
                    // a run that began inside the first 10 s is walked back to its own first second.
                    while at > 1 && s[at - 1] < lim {
                        at -= 1;
                    }
                    return Some(Changepoint { at_s: at as u32, before_bps: base, after_bps: median(&s[at..=end]), bytes_before: bytes_upto(s, at), early_baseline: at < RUN_S });
                }
            } else {
                run = 0;
            }
        }
    }
    None
}

/// A drop in the first few seconds makes the 10 s median the post-drop level. A baseline of at least 3 s, all of it
/// above the 60% line (so a one- or two-second burst is not a baseline), followed by a 10 s run under 60% of its median.
fn early_rule(s: &[f64]) -> Option<Changepoint> {
    for i in 3..RUN_S {
        let b = median(&s[..i]);
        let lim = b * DROP_FRACTION;
        if b > 0.0 && s[..i].iter().all(|v| *v >= lim) && s[i..i + RUN_S].iter().all(|v| *v < lim) {
            return Some(Changepoint { at_s: i as u32, before_bps: b, after_bps: median(&s[i..i + RUN_S]), bytes_before: bytes_upto(s, i), early_baseline: true });
        }
    }
    None
}

/// The G2 stop: true once a sustained drop was seen and at least `after_s` seconds have passed since it started.
#[cfg(test)]
pub fn drop_stop_due(s: &[f64], after_s: u64) -> bool {
    first_sustained_drop(s).is_some_and(|c| s.len() as u64 >= c.at_s as u64 + after_s)
}

/// Change from level `a` (before) to `b` (after), relative to `a`: the same measure the UI prints.
fn rel(a: f64, b: f64) -> f64 {
    if a.abs() > 0.0 {
        (a - b).abs() / a.abs()
    } else if b.abs() > 0.0 {
        f64::INFINITY
    } else {
        0.0
    }
}

#[allow(clippy::needless_range_loop)] // the index walks several slices in step; an iterator would hide that
fn split(s: &[f64], a: usize, b: usize, out: &mut Vec<usize>) {
    if b - a < 2 * RUN_S {
        return;
    }
    // Best single split of [a, b) by least squares on the mean (largest between-segment sum of squares).
    let total: f64 = s[a..b].iter().sum();
    let n = (b - a) as f64;
    let mut left = 0.0;
    let mut best: Option<(usize, f64)> = None;
    for k in a..b - RUN_S {
        left += s[k];
        let k1 = k + 1;
        if k1 - a < RUN_S {
            continue;
        }
        let (n1, n2) = ((k1 - a) as f64, (b - k1) as f64);
        let d = left / n1 - (total - left) / n2;
        let gain = n1 * n2 / n * d * d;
        if best.is_none_or(|(_, g)| gain > g) {
            best = Some((k1, gain));
        }
    }
    let Some((k, _)) = best else { return };
    let local = rel(median(&s[k - RUN_S..k]), median(&s[k..k + RUN_S]));
    let whole = rel(median(&s[a..k]), median(&s[k..b]));
    if local < MIN_SHIFT || whole < MIN_SHIFT {
        return;
    }
    out.push(k);
    split(s, a, k, out);
    split(s, k, b, out);
}

/// Every abrupt level change of at least 15% (see the module note), in time order.
pub fn level_shifts(s: &[f64]) -> Vec<Changepoint> {
    let mut at = Vec::new();
    split(s, 0, s.len(), &mut at);
    at.sort_unstable();
    let mut bounds = vec![0usize];
    bounds.extend(at.iter().copied());
    bounds.push(s.len());
    at.iter()
        .enumerate()
        .map(|(i, &k)| Changepoint { at_s: k as u32, before_bps: median(&s[bounds[i]..k]), after_bps: median(&s[k..bounds[i + 2]]), bytes_before: bytes_upto(s, k), early_baseline: false })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic +-`amp` (fraction) uniform noise from a fixed linear congruential sequence.
    fn noisy(v: &[f64], amp: f64, seed: u64) -> Vec<f64> {
        let mut x = seed;
        v.iter()
            .map(|y| {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let u = (x >> 11) as f64 / (1u64 << 53) as f64; // [0, 1)
                y * (1.0 + amp * (2.0 * u - 1.0))
            })
            .collect()
    }
    fn steps(levels: &[(f64, usize)]) -> Vec<f64> {
        levels.iter().flat_map(|&(v, n)| std::iter::repeat_n(v, n)).collect()
    }

    #[test]
    fn per_second_sums_whole_seconds_only() {
        let bins: Vec<u64> = (0..25).map(|_| 10).collect();
        assert_eq!(per_second(&bins, 10), vec![100.0, 100.0], "the half second at the end is dropped");
        assert!(per_second(&bins, 0).is_empty());
    }

    #[test]
    fn g2_rule_finds_the_cache_drop_at_the_exact_second() {
        let s = steps(&[(3000.0, 80), (1400.0, 150)]);
        let c = first_sustained_drop(&s).unwrap();
        assert_eq!(c.at_s, 80);
        assert_eq!((c.before_bps, c.after_bps), (3000.0, 1400.0));
        assert_eq!(c.bytes_before, 240_000, "cache as seen = bytes before the drop");
        assert!(!drop_stop_due(&s[..80 + 119], 120));
        assert!(drop_stop_due(&s[..80 + 120], 120), "the G2 stop is the drop plus 120 s");
    }

    #[test]
    fn g2_rule_ignores_a_short_dip_and_a_shallow_step() {
        let mut s = steps(&[(3000.0, 100)]);
        for v in &mut s[40..49] {
            *v = 100.0; // 9 s below 60%: not sustained
        }
        assert_eq!(first_sustained_drop(&s), None);
        assert_eq!(first_sustained_drop(&steps(&[(3000.0, 50), (1900.0, 50)])), None, "63% of baseline is not a G2 drop");
        assert_eq!(first_sustained_drop(&steps(&[(3000.0, 19)])), None, "under 20 s cannot be judged");
        assert_eq!(first_sustained_drop(&steps(&[(0.0, 40)])), None, "no baseline");
    }

    #[test]
    fn g2_rule_under_noise_is_within_two_samples() {
        let s = noisy(&steps(&[(3000.0, 60), (1500.0, 100)]), 0.10, 7);
        let c = first_sustained_drop(&s).unwrap();
        assert!((c.at_s as i64 - 60).abs() <= 2, "at {}", c.at_s);
    }

    /// a drop inside the first 10 s is found at its own second with `early_baseline` (the baseline is the
    /// median of the seconds before it), never reported late or as nothing.
    #[test]
    fn g2_rule_reports_an_early_drop_at_its_second() {
        let c = first_sustained_drop(&steps(&[(3000.0, 7), (1000.0, 100)])).unwrap();
        assert_eq!((c.at_s, c.early_baseline, c.before_bps, c.bytes_before), (7, true, 3000.0, 21_000));
        let c = first_sustained_drop(&steps(&[(3000.0, 4), (1000.0, 100)])).unwrap();
        assert_eq!((c.at_s, c.early_baseline), (4, true));
        assert!(!first_sustained_drop(&steps(&[(3000.0, 60), (1000.0, 60)])).unwrap().early_baseline);
        assert_eq!(first_sustained_drop(&noisy(&steps(&[(2000.0, 120)]), 0.10, 5)), None, "noisy flat start");
        assert_eq!(first_sustained_drop(&steps(&[(1000.0, 50)])), None, "flat from the first second");
        // A first-second burst (G2b: 6879 MB/s for one second, then 3846) is not a drop: the real one at 80 s is found.
        let c = first_sustained_drop(&steps(&[(6879.0, 1), (3846.0, 79), (1400.0, 150)])).unwrap();
        assert_eq!((c.at_s, c.early_baseline), (80, false));
        assert_eq!(first_sustained_drop(&steps(&[(6879.0, 2), (3846.0, 100)])), None, "a 2 s burst then flat");
        // a deeper later drop must not hide the early one.
        let c = first_sustained_drop(&steps(&[(3000.0, 4), (1000.0, 50), (400.0, 100)])).unwrap();
        assert_eq!((c.at_s, c.early_baseline, c.before_bps), (4, true, 3000.0));
    }

    /// the 15% is measured against the level before the change, the same way the UI prints it, so a +16%
    /// rise counts like a -16% fall.
    #[test]
    fn level_shift_threshold_is_relative_to_the_level_before() {
        assert_eq!(level_shifts(&steps(&[(1000.0, 60), (1160.0, 60)])).iter().map(|c| c.at_s).collect::<Vec<_>>(), vec![60]);
        assert_eq!(level_shifts(&steps(&[(1000.0, 60), (840.0, 60)])).iter().map(|c| c.at_s).collect::<Vec<_>>(), vec![60]);
        assert!(level_shifts(&steps(&[(1000.0, 60), (1140.0, 60)])).is_empty());
    }

    #[test]
    fn level_shifts_finds_a_staircase_down_and_a_step_up() {
        // Shaped like the G2b fill logs: several down steps, then a recovery step up.
        let s = steps(&[(3846.0, 40), (2986.0, 40), (1902.0, 40), (1414.0, 40), (2715.0, 40)]);
        let at: Vec<u32> = level_shifts(&s).iter().map(|c| c.at_s).collect();
        assert_eq!(at, vec![40, 80, 120, 160]);
        let up = level_shifts(&s).pop().unwrap();
        assert_eq!((up.before_bps, up.after_bps), (1414.0, 2715.0));
        assert_eq!(up.bytes_before, 40 * (3846 + 2986 + 1902 + 1414));
    }

    #[test]
    fn level_shifts_under_noise_is_within_two_samples() {
        let s = noisy(&steps(&[(3000.0, 60), (1500.0, 60), (2400.0, 60)]), 0.10, 11);
        let at: Vec<u32> = level_shifts(&s).iter().map(|c| c.at_s).collect();
        assert_eq!(at.len(), 2, "{at:?}");
        assert!((at[0] as i64 - 60).abs() <= 2 && (at[1] as i64 - 120).abs() <= 2, "{at:?}");
    }

    #[test]
    fn level_shifts_rejects_noise_drift_wobble_and_a_dip() {
        assert!(level_shifts(&noisy(&steps(&[(2000.0, 300)]), 0.10, 3)).is_empty(), "noisy flat");
        let drift: Vec<f64> = (0..300).map(|i| 2000.0 - 2.0 * i as f64).collect(); // -30% over 300 s
        assert!(level_shifts(&drift).is_empty(), "slow drift is not a step");
        let wobble: Vec<f64> = (0..200).map(|i| if i % 2 == 0 { 2160.0 } else { 1840.0 }).collect(); // +-8%
        assert!(level_shifts(&wobble).is_empty(), "wobble");
        let mut dip = steps(&[(2000.0, 120)]);
        dip[60] = 0.0;
        assert!(level_shifts(&dip).is_empty(), "one-sample dip");
        assert!(level_shifts(&steps(&[(2000.0, 19)])).is_empty(), "too short to split");
        assert!(level_shifts(&[]).is_empty());
    }
}

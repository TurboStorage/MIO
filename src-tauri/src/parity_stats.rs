//! The statistics behind the parity harness: paired relative differences with a 95% t interval, the reference
//! tool's own run-to-run noise (CV), and the pass/fail gates. Pure functions, no I/O.

pub fn mean(v: &[f64]) -> f64 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }
}

/// Sample standard deviation (n - 1).
pub fn sd(v: &[f64]) -> f64 {
    if v.len() < 2 { return 0.0; }
    let m = mean(v);
    (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (v.len() - 1) as f64).sqrt()
}

/// Coefficient of variation in percent.
pub fn cv_pct(v: &[f64]) -> f64 {
    let m = mean(v);
    if m == 0.0 { 0.0 } else { sd(v) / m.abs() * 100.0 }
}

/// Two-sided 95% Student t critical value for `df` degrees of freedom.
pub fn t95(df: usize) -> f64 {
    const T: [f64; 30] = [
        12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179, 2.160, 2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086,
        2.080, 2.074, 2.069, 2.064, 2.060, 2.056, 2.052, 2.048, 2.045, 2.042,
    ];
    match df {
        0 => f64::INFINITY,
        1..=30 => T[df - 1],
        31..=60 => 2.0,
        _ => 1.96,
    }
}

/// Relative difference of paired runs, in percent: mean of `a_i / b_i - 1` with its 95% confidence interval.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RelDiff {
    pub n: usize,
    pub mean_pct: f64,
    pub lo_pct: f64,
    pub hi_pct: f64,
}

/// `a` is ours, `b` the reference, paired by position. None when fewer than 2 usable pairs.
pub fn paired_rel_diff(a: &[f64], b: &[f64]) -> Option<RelDiff> {
    let d: Vec<f64> = a.iter().zip(b).filter(|(_, &y)| y != 0.0 && y.is_finite()).map(|(&x, &y)| (x / y - 1.0) * 100.0).collect();
    if d.len() < 2 { return None; }
    let (m, s) = (mean(&d), sd(&d));
    let half = t95(d.len() - 1) * s / (d.len() as f64).sqrt();
    Some(RelDiff { n: d.len(), mean_pct: m, lo_pct: m - half, hi_pct: m + half })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Throughput, IOPS and average latency.
    Central,
    /// p99 and beyond.
    Tail,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub pass: bool,
    /// The tolerance used, in percent either side.
    pub tolerance_pct: f64,
    /// The reference's own noise was above the plain threshold, so the gate widened to it.
    pub noise_floor_limited: bool,
}

/// The gate: the 95% interval of the relative difference must lie inside the tolerance. Central metrics: 1% (the
/// reference's own CV when that is larger, flagged `noise_floor_limited`). Tail percentiles: max(5%, 2 x CV).
pub fn gate(d: &RelDiff, kind: Kind, cv_ref_pct: f64) -> Verdict {
    let (tol, limited) = match kind {
        Kind::Central => if cv_ref_pct > 1.0 { (cv_ref_pct, true) } else { (1.0, false) },
        Kind::Tail => (5f64.max(2.0 * cv_ref_pct), false),
    };
    Verdict { pass: d.lo_pct >= -tol && d.hi_pct <= tol, tolerance_pct: tol, noise_floor_limited: limited }
}

/// The Peak Native rule: peak must not fall below the compatibility mode (nor the baseline) by more than the noise.
/// `d` is peak against that other series.
pub fn peak_not_below(d: &RelDiff, noise_pct: f64) -> bool {
    d.hi_pct >= -noise_pct.max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mean_sd_cv() {
        let v = [10.0, 12.0, 14.0, 16.0];
        assert_eq!(mean(&v), 13.0);
        assert!((sd(&v) - 2.581988897).abs() < 1e-6);
        assert!((cv_pct(&v) - 19.8614).abs() < 1e-3);
        assert_eq!((sd(&[5.0]), cv_pct(&[]), cv_pct(&[0.0, 0.0])), (0.0, 0.0, 0.0));
    }

    #[test]
    fn t_values_match_the_table() {
        assert_eq!((t95(1), t95(4), t95(30)), (12.706, 2.776, 2.042));
        assert_eq!(t95(1000), 1.96);
        assert!(t95(0).is_infinite());
    }

    #[test]
    fn identical_series_pass_and_a_five_percent_gap_fails() {
        let b = [100.0, 101.0, 99.0, 100.5, 99.5];
        let same = paired_rel_diff(&b, &b).unwrap();
        assert_eq!((same.mean_pct, same.lo_pct, same.hi_pct), (0.0, 0.0, 0.0));
        assert!(gate(&same, Kind::Central, 0.5).pass);
        let a: Vec<f64> = b.iter().map(|x| x * 0.97).collect();
        let d = paired_rel_diff(&a, &b).unwrap();
        assert!((d.mean_pct + 3.0).abs() < 1e-9);
        assert!(!gate(&d, Kind::Central, 0.5).pass);
        assert!(gate(&d, Kind::Tail, 0.5).pass, "tail tolerance is 5%");
    }

    #[test]
    fn noisy_references_widen_the_gate_and_say_so() {
        let d = RelDiff { n: 5, mean_pct: 1.5, lo_pct: -1.8, hi_pct: 3.0 };
        let v = gate(&d, Kind::Central, 3.5);
        assert!(v.pass && v.noise_floor_limited && v.tolerance_pct == 3.5);
        let q = gate(&d, Kind::Central, 0.4);
        assert!(!q.pass && !q.noise_floor_limited && q.tolerance_pct == 1.0);
        assert_eq!(gate(&d, Kind::Tail, 4.0).tolerance_pct, 8.0, "tail: 2 x CV beats the 5% floor");
    }

    #[test]
    fn interval_uses_the_t_value_for_the_pair_count() {
        let a = [101.0, 99.0, 102.0, 98.0, 100.0];
        let b = [100.0; 5];
        let d = paired_rel_diff(&a, &b).unwrap();
        let rel: Vec<f64> = a.iter().map(|x| x - 100.0).collect();
        let half = 2.776 * sd(&rel) / 5f64.sqrt();
        assert!((d.hi_pct - d.mean_pct - half).abs() < 1e-9 && (d.mean_pct - d.lo_pct - half).abs() < 1e-9);
        assert!(paired_rel_diff(&[1.0], &[1.0]).is_none() && paired_rel_diff(&[1.0, 2.0], &[0.0, 0.0]).is_none());
    }

    #[test]
    fn peak_must_not_fall_below_its_compat_mode() {
        let ok = RelDiff { n: 5, mean_pct: 0.2, lo_pct: -0.6, hi_pct: 1.0 };
        let bad = RelDiff { n: 5, mean_pct: -4.0, lo_pct: -5.0, hi_pct: -3.0 };
        assert!(peak_not_below(&ok, 0.5) && !peak_not_below(&bad, 0.5));
    }
}

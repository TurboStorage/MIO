//! Statistics for honest headlines: median, CV, an order-statistic CI for the median, and the
//! five-round window figures of SNIA PTS (range and best-fit-slope excursion as a share of the window mean).
//! Pure, no dependencies. Thresholds: PTS 2.0.2 range <= 20% and slope <= 10%; the app's own "settled" gate stays
//! 2% / 1% and is reported separately (`window_stats(..).tool_settled`).

pub fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// The one median every score and gate uses (pass headlines, pass spread, the CPU quiet gate): the middle value, or the
/// mean of the two middle ones for an even count. None when empty or when any value is not finite.
pub fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() || v.iter().any(|x| !x.is_finite()) {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    Some(if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 })
}

/// Coefficient of variation (sample standard deviation / mean), as a fraction. None for fewer than 2 values or a
/// non-positive mean.
pub fn cv(v: &[f64]) -> Option<f64> {
    if v.len() < 2 {
        return None;
    }
    let m = mean(v)?;
    if m <= 0.0 {
        return None;
    }
    let var = v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (v.len() - 1) as f64;
    Some(var.sqrt() / m)
}

/// P(X <= k) for X ~ Bin(n, 0.5), exact.
fn binom_half_cdf(n: u32, k: u32) -> f64 {
    let mut term = 0.5f64.powi(n as i32);
    let mut sum = term;
    for i in 0..k {
        term = term * (n - i) as f64 / (i + 1) as f64;
        sum += term;
    }
    sum
}

/// Distribution-free confidence interval for the median from order statistics: (low, high, achieved confidence).
/// Picks the tightest symmetric pair of ranks whose coverage is at least `conf` (e.g. 0.95); None when n is too
/// small to reach it, so callers must show "CI not met" rather than a made-up interval.
pub fn median_ci(v: &[f64], conf: f64) -> Option<(f64, f64, f64)> {
    let n = v.len() as u32;
    if n < 2 {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    // Coverage of [s[j], s[n-1-j]] (0-based; j ranks dropped from each end) is 1 - 2 * P(X <= j), X ~ Bin(n, 0.5).
    let mut best: Option<(u32, f64)> = None;
    for j in 0..n / 2 {
        let cover = 1.0 - 2.0 * binom_half_cdf(n, j);
        if cover >= conf {
            best = Some((j, cover));
        } else {
            break;
        }
    }
    best.map(|(j, c)| (s[j as usize], s[(n - 1 - j) as usize], c))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowStats {
    pub mean: f64,
    /// (max - min) / mean, percent.
    pub range_pct: f64,
    /// Best-fit line's change across the window (last fitted minus first fitted point) / mean, percent, absolute.
    pub slope_pct: f64,
    /// SNIA PTS 2.0.2: range <= 20% and slope <= 10%.
    pub pts_steady: bool,
    /// The app's own gate: range <= 2% and slope <= 1%.
    pub tool_settled: bool,
    /// Pearson correlation coefficient of round index against value over the window (signed; the same as the
    /// correlation between the best-fit line and the data, up to the sign of the slope). None when the window is flat
    /// (zero variance), where the coefficient is undefined. SNIA PTS 2.0.2 7.3.4, 8.3.5, 9.3.4 require it in the report.
    pub correlation: Option<f64>,
}

/// The latest `window` rounds (PTS: 5) of a tracked variable. None when there are fewer rounds or the mean is not
/// positive. Same least-squares maths as the engine's `settled` (bench.rs), for any window length.
pub fn window_stats(rounds: &[f64], window: usize) -> Option<WindowStats> {
    if window < 2 || rounds.len() < window {
        return None;
    }
    let w = &rounds[rounds.len() - window..];
    let m = mean(w)?;
    if m <= 0.0 {
        return None;
    }
    let (lo, hi) = w.iter().fold((f64::MAX, f64::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
    let xm = (window as f64 - 1.0) / 2.0;
    let sxx: f64 = (0..window).map(|i| (i as f64 - xm).powi(2)).sum();
    let slope = w.iter().enumerate().map(|(i, v)| (i as f64 - xm) * (v - m)).sum::<f64>() / sxx;
    let range_pct = (hi - lo) / m * 100.0;
    let slope_pct = (slope * (window as f64 - 1.0)).abs() / m * 100.0;
    let sxy: f64 = w.iter().enumerate().map(|(i, v)| (i as f64 - xm) * (v - m)).sum();
    let syy: f64 = w.iter().map(|v| (v - m).powi(2)).sum();
    // A flat window has no variance: the coefficient is undefined, not zero. The tolerance keeps float noise from
    // passing as variance.
    let correlation = (syy > f64::EPSILON * m * m * window as f64).then(|| (sxy / (sxx * syy).sqrt()).clamp(-1.0, 1.0));
    Some(WindowStats {
        mean: m,
        range_pct,
        slope_pct,
        pts_steady: range_pct <= crate::pts::STEADY_RANGE_PCT && slope_pct <= crate::pts::STEADY_SLOPE_PCT,
        tool_settled: range_pct <= TOOL_SETTLED_RANGE_PCT && slope_pct <= TOOL_SETTLED_SLOPE_PCT,
        correlation,
    })
}

/// The app's own "settled" gate (not PTS): range and slope excursion, percent of the window mean.
const TOOL_SETTLED_RANGE_PCT: f64 = 2.0;
const TOOL_SETTLED_SLOPE_PCT: f64 = 1.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steady_flags_flip_at_the_limits_they_are_named_for() {
        // the PTS flag reads pts's STEADY_* constants, not a second copy of 20 and 10. A symmetric window
        // [m-k, m+k, m-k, m+k, m] has a range of 2k percent, and the range limit is the binding one there.
        let window = |k: f64| window_stats(&[100.0 - k, 100.0 + k, 100.0 - k, 100.0 + k, 100.0], 5).unwrap();
        let half = crate::pts::STEADY_RANGE_PCT / 2.0;
        assert!(window(half - 0.5).pts_steady && !window(half + 0.5).pts_steady, "PTS steady follows STEADY_RANGE_PCT");
        let settled = TOOL_SETTLED_RANGE_PCT / 2.0;
        assert!(window(settled - 0.1).tool_settled && !window(settled + 0.1).tool_settled, "the app's settled gate is its own limit");
    }
    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }
    #[test]
    fn median_and_cv() {
        assert_eq!(median(&[90.0, 100.0, 95.0]), Some(95.0));
        assert_eq!(median(&[1.0, 3.0, 2.0, 4.0]), Some(2.5));
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[1.0, f64::INFINITY]), None, "a non-finite value has no median");
        assert!(near(cv(&[100.0, 100.0, 100.0]).unwrap(), 0.0));
        assert!((cv(&[90.0, 100.0, 110.0]).unwrap() - 0.1).abs() < 1e-9);
        assert_eq!(cv(&[5.0]), None);
    }
    #[test]
    fn median_ci_needs_enough_runs() {
        assert_eq!(median_ci(&[1.0, 2.0, 3.0, 4.0, 5.0], 0.95), None, "n=5 cannot reach 95%");
        // n=6: full range covers 1 - 2/64 = 96.9%.
        let six: Vec<f64> = (1..=6).map(|x| x as f64).collect();
        let (lo, hi, c) = median_ci(&six, 0.95).unwrap();
        assert!((lo, hi) == (1.0, 6.0) && (c - 0.96875).abs() < 1e-9);
        // n=10: ranks 2..9 cover 1 - 2*P(X<=1) = 97.85%; ranks 3..8 cover 89.1% (<95%).
        let ten: Vec<f64> = (1..=10).map(|x| x as f64).collect();
        let (lo, hi, c) = median_ci(&ten, 0.95).unwrap();
        assert!((lo, hi) == (2.0, 9.0), "{lo} {hi} {c}");
        assert!((c - 0.978515625).abs() < 1e-9);
    }
    #[test]
    fn flat_window_is_steady_both_ways() {
        let s = window_stats(&[100.0, 100.0, 100.0, 100.0, 100.0], 5).unwrap();
        assert!(near(s.range_pct, 0.0) && near(s.slope_pct, 0.0) && s.pts_steady && s.tool_settled);
    }
    #[test]
    fn decay_then_flat_uses_only_the_last_window() {
        let rounds = [400.0, 250.0, 160.0, 120.0, 105.0, 100.0, 100.0, 100.0, 100.0, 100.0];
        let s = window_stats(&rounds, 5).unwrap();
        assert!(near(s.mean, 100.0) && s.pts_steady && s.tool_settled);
        assert!(!window_stats(&rounds[..6], 5).unwrap().pts_steady, "window still on the decay");
    }
    #[test]
    fn pts_and_tool_thresholds_differ() {
        // range 10% of mean, flat trend: PTS-steady, not tool-settled.
        let s = window_stats(&[95.0, 105.0, 95.0, 105.0, 100.0], 5).unwrap();
        assert!(near(s.range_pct, 10.0));
        assert!(s.pts_steady && !s.tool_settled);
        // ramp 90..110: fitted line rises 20% of the mean across the window
        let r = window_stats(&[90.0, 95.0, 100.0, 105.0, 110.0], 5).unwrap();
        assert!(near(r.slope_pct, 20.0) && near(r.range_pct, 20.0) && !r.pts_steady);
    }
    #[test]
    fn correlation_of_a_straight_rise_is_one_and_of_a_fall_is_minus_one() {
        // Perfectly linear: r = 1.0 (the slope excursion is 20% here, not 0: a line that rises is not flat).
        let up = window_stats(&[90.0, 95.0, 100.0, 105.0, 110.0], 5).unwrap();
        assert!(near(up.correlation.unwrap(), 1.0), "{:?}", up.correlation);
        let down = window_stats(&[110.0, 105.0, 100.0, 95.0, 90.0], 5).unwrap();
        assert!(near(down.correlation.unwrap(), -1.0), "{:?}", down.correlation);
    }
    #[test]
    fn correlation_of_a_flat_window_is_undefined() {
        let s = window_stats(&[100.0, 100.0, 100.0, 100.0, 100.0], 5).unwrap();
        assert_eq!(s.correlation, None, "zero variance: no coefficient, not NaN");
    }
    #[test]
    fn correlation_of_noisy_windows_by_hand() {
        // [1,3,2,5,4]: mean 3, Sxy = 8, Sxx = Syy = 10, so r = 8 / sqrt(100) = 0.8. Scaling does not change r.
        let s = window_stats(&[1.0, 3.0, 2.0, 5.0, 4.0], 5).unwrap();
        assert!(near(s.correlation.unwrap(), 0.8), "{:?}", s.correlation);
        let scaled = window_stats(&[100.0, 300.0, 200.0, 500.0, 400.0], 5).unwrap();
        assert!(near(scaled.correlation.unwrap(), 0.8));
        // [95,105,95,105,100]: Sxy = 10, Sxx = 10, Syy = 100, so r = 1 / sqrt(10) = 0.316...
        let s = window_stats(&[95.0, 105.0, 95.0, 105.0, 100.0], 5).unwrap();
        assert!((s.correlation.unwrap() - 1.0 / 10f64.sqrt()).abs() < 1e-9);
        // The coefficient reads the last window only: last five [5,4,6,7,8] have mean 6, Sxy = 9, Syy = 10, r = 0.9.
        let s = window_stats(&[1.0, 9.0, 1.0, 3.0, 2.0, 5.0, 4.0, 6.0, 7.0, 8.0], 5).unwrap();
        assert!(near(s.correlation.unwrap(), 0.9), "{:?}", s.correlation);
    }
    #[test]
    fn short_or_zero_inputs_give_none() {
        assert_eq!(window_stats(&[1.0, 2.0], 5), None);
        assert_eq!(window_stats(&[0.0; 5], 5), None);
    }
}

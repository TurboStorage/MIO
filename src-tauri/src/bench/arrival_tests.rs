//! Poisson arrivals for rate-capped rows: the gap draw, the schedule, and the seed contract.
//! Fixture-only: no file or device I/O.

use super::worker::{poisson_gap_ns, Arrival, Pacer, Xor};
use std::time::{Duration, Instant};

/// First five gaps (ns) of `poisson_gap_ns` for RNG state 7 and mean 1e6 ns. The same test runs on Windows and under
/// WSL, so a math-library difference between the two OSes would fail one of them.
const GOLDEN_GAPS_SEED7: [u128; 5] = [21_613_182, 826_616, 280_705, 751_727, 777_876];

#[test]
fn poisson_gap_has_the_requested_mean_and_exponential_spread() {
    let mut x = Xor(0x9E37_79B9_7F4A_7C15);
    let n = 1_000_000u64;
    let mean = 1_000_000.0f64;
    let (mut s, mut s2) = (0f64, 0f64);
    for _ in 0..n {
        let g = poisson_gap_ns(&mut x, mean) as f64;
        s += g;
        s2 += g * g;
    }
    let m = s / n as f64;
    let cv = (s2 / n as f64 - m * m).sqrt() / m;
    assert!((m - mean).abs() / mean < 0.01, "mean gap {m} is not within 1% of {mean}");
    assert!((cv - 1.0).abs() < 0.01, "coefficient of variation {cv} is not near 1 (exponential)");
}

#[test]
fn poisson_golden_gaps_match_on_every_os() {
    let mut x = Xor(7);
    let g: Vec<u128> = (0..5).map(|_| poisson_gap_ns(&mut x, 1_000_000.0)).collect();
    assert_eq!(g, GOLDEN_GAPS_SEED7.to_vec(), "gaps for seed 7: {g:?}");
}

#[test]
fn fixed_arrivals_keep_k_times_the_interval() {
    let s = Instant::now();
    let mut p = Pacer::new(s, Some(1000), None, 4096, 1, None);
    for k in 1..=5u64 {
        let due = p.peek_due(None).unwrap();
        assert_eq!(due.duration_since(s), Duration::from_millis(k));
        p.commit(due, s);
    }
}

#[test]
fn poisson_arrivals_increase_and_repeat_for_one_seed() {
    let s = Instant::now();
    let run = |seed: u64| {
        let mut p = Pacer::with_arrival(s, Some(1000), None, 4096, 1, None, Arrival::Poisson, seed);
        let mut v = Vec::new();
        for _ in 0..200_000 {
            let due = p.peek_due(None).unwrap();
            v.push(due.duration_since(s).as_nanos());
            p.commit(due, s);
        }
        v
    };
    let a = run(42);
    assert_eq!(a, run(42), "same seed, same schedule");
    assert_ne!(a, run(43), "another seed gives another schedule");
    assert!(a.windows(2).all(|w| w[1] > w[0]), "arrivals strictly increase");
    let mean = *a.last().unwrap() as f64 / a.len() as f64;
    assert!((mean - 1e6).abs() / 1e6 < 0.01, "mean interval {mean} ns is not within 1% of 1 ms");
}

#[test]
fn poisson_without_a_rate_cap_is_refused_before_any_io() {
    use super::runner::check_knobs;
    use super::spec::TestSpec;
    use super::spec::Tuning;
    let row = |arrival: &str, rate: Option<u64>| TestSpec { name: "row".into(), bs: 4096, qd: 1, threads: 1, arrival: Some(arrival.into()), rate_iops: rate, ..Default::default() };
    let t = Tuning::default();
    let e = check_knobs(&row("poisson", None), &t, false).unwrap_err();
    assert!(e.contains("Poisson arrivals need a rate cap"), "{e}");
    assert!(check_knobs(&row("poisson", Some(100)), &t, false).is_ok());
    assert!(check_knobs(&row("fixed", None), &t, false).is_ok());
    let e = check_knobs(&row("bursty", Some(100)), &t, false).unwrap_err();
    assert!(e.contains("is not fixed or poisson"), "{e}");
}

#[test]
fn arrival_parse_defaults_to_fixed_and_ignores_case() {
    assert_eq!(Arrival::parse(None), Arrival::Fixed);
    assert_eq!(Arrival::parse(Some("fixed")), Arrival::Fixed);
    assert_eq!(Arrival::parse(Some(" Poisson ")), Arrival::Poisson);
}

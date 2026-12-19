//! Cache recovery bursts, judged from the fill's own per-second data: the cache speed, the post-cache speed, the drop line
//! between them, a burst that starts above the line is recovered and writes until the smoothed speed drops under it, a burst
//! that starts at or below it is a 10 s probe, and a thermal dip that comes back inside the smoothing window does not end it.
//! The historical fixture contains per-second samples for fill 1 and the written seconds of each burst.

use super::profile::{analyze_recovery, cache_profile, hot_mask, read_burst, BurstEnd, ProfileConfig, Sample, GB, HOT_HOLD_S, MB};

const G_PERSEC: &str = include_str!("external_fixtures/recovery-fill1-and-bursts.csv");

/// Fill-1 samples and the four bursts' written seconds, parsed from the fixture.
fn g_rows() -> (Vec<Sample>, Vec<Vec<f64>>) {
    let mut fill1 = Vec::new();
    let mut bursts: Vec<Vec<f64>> = vec![Vec::new(); 4];
    for line in G_PERSEC.lines().skip(2) {
        let c: Vec<&str> = line.split(',').collect();
        let t_s: f64 = c[0].parse().unwrap();
        let mbps: f64 = c[3].parse().unwrap();
        let bytes_cum: u64 = c[4].parse().unwrap();
        if c[2].is_empty() {
            fill1.push(Sample { t_s, fill: 1, bytes_cum, mbps, temp_c: c[5].parse().ok(), ..Default::default() });
        } else {
            let b: usize = c[2].parse().unwrap();
            bursts[b - 1].push(mbps);
        }
    }
    (fill1, bursts)
}

/// A fill of consecutive seconds, one (seconds, MB/s) segment after another.
fn fill_of(segs: &[(usize, f64)]) -> Vec<Sample> {
    let (mut out, mut bytes, mut t) = (Vec::new(), 0u64, 0.0f64);
    for &(n, mbps) in segs {
        for _ in 0..n {
            t += 1.0;
            bytes += (mbps * MB) as u64;
            out.push(Sample { t_s: t, fill: 1, bytes_cum: bytes, mbps, temp_c: Some(40.0), ..Default::default() });
        }
    }
    out
}

/// Appends one recovery burst (written seconds only) after `samples`.
fn push_burst(samples: &mut Vec<Sample>, burst: u8, mbps: &[f64]) {
    let (mut bytes, mut t) = samples.last().map_or((0, 0.0), |s| (s.bytes_cum, s.t_s));
    for &m in mbps {
        t += 1.0;
        bytes += (m * MB) as u64;
        samples.push(Sample { t_s: t, fill: 0, bytes_cum: bytes, mbps: m, burst: Some(burst), temp_c: Some(40.0), ..Default::default() });
    }
}

fn cfg_one_burst() -> ProfileConfig {
    ProfileConfig { recovery_gaps_s: vec![30], ..ProfileConfig::default() }
}

#[test]
fn g_like_fill_gives_a_cache_speed_a_post_cache_speed_and_a_drop_line_halfway_between() {
    let (fill1, _) = g_rows();
    let p = cache_profile(&fill1).expect("the G fill has a profile");
    assert!((4200.0..4900.0).contains(&p.cache_mbps), "cache speed is the early fast region, not its peak: {p:?}");
    assert!((1200.0..1800.0).contains(&p.post_cache_mbps), "post-cache speed is the last stretch before the near-full tail: {p:?}");
    assert!((p.drop_line_mbps - (p.cache_mbps + p.post_cache_mbps) / 2.0).abs() < 1e-6, "the drop line is the midpoint: {p:?}");
    let cache_gb = p.cache_bytes.expect("the G fill drops to post-cache") as f64 / GB;
    assert!((100.0..600.0).contains(&cache_gb), "bytes written before the fill's own drop: {cache_gb} GB");
}

#[test]
fn g_like_bursts_at_about_3_2_gb_s_are_recovered_and_are_not_ended_by_the_old_10_second_rule() {
    // Regression for the 2026-12-15 run: every burst started at 3.2 to 3.9 GB/s, above the 3.05 GB/s drop line, and was cut at 10 s.
    let (fill1, bursts) = g_rows();
    let p = cache_profile(&fill1).unwrap();
    for (k, mbps) in bursts.iter().enumerate() {
        let r = read_burst(mbps, p.drop_line_mbps, p.floor_mbps, &[]);
        assert!(r.start_mbps > p.drop_line_mbps, "burst {} starts above the drop line: {}", k + 1, r.start_mbps);
        assert!(!matches!(r.end, Some(BurstEnd::Probe { .. })), "burst {} is recovered, so it is not a 10 s probe", k + 1);
    }
}

#[test]
fn a_recovered_burst_writes_until_the_smoothed_speed_drops_under_the_line() {
    let (fill1, _) = g_rows();
    let p = cache_profile(&fill1).unwrap();
    // 50 s at about 3.2 GB/s with a 3.1 to 3.3 sawtooth (above the line), then 20 s at the post-cache speed.
    let mut burst: Vec<f64> = (0..50).map(|i| if i % 2 == 0 { 3300.0 } else { 3100.0 }).collect();
    burst.extend(std::iter::repeat_n(1500.0, 20));
    let r = read_burst(&burst, p.drop_line_mbps, p.floor_mbps, &[]);
    match r.end {
        Some(BurstEnd::Dropped { at }) => assert!((50..=53).contains(&at), "drop at {at}, expected at the 50 s step plus the 5 s smoothing lag"),
        other => panic!("expected a drop, got {other:?}"),
    }
    assert_eq!(r.thermal_dips, 0);
}

#[test]
fn a_burst_that_starts_at_the_post_cache_level_is_not_recovered_and_probes_ten_seconds() {
    let (fill1, _) = g_rows();
    let p = cache_profile(&fill1).unwrap();
    let r = read_burst(&[1500.0; 60], p.drop_line_mbps, p.floor_mbps, &[]);
    assert_eq!(r.end, Some(BurstEnd::Probe { at: 9 }), "a 10 s probe and no more");
    let mut samples = fill1.clone();
    push_burst(&mut samples, 1, &[1500.0; 60]);
    let out = analyze_recovery(&samples, &cfg_one_burst(), &[], false);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].outcome, "not_recovered");
    assert_eq!(out[0].recovered_bytes, None);
    assert_eq!(out[0].recovered_vs_fill_cache, None);
}

#[test]
fn a_thermal_dip_that_comes_back_inside_the_smoothing_window_does_not_end_the_burst() {
    // 20 s at 3.2 GB/s, a 3 s dip to 1.0 GB/s that comes back, 20 s at 3.2 GB/s, then the post-cache level.
    let mut burst: Vec<f64> = vec![3200.0; 20];
    burst.extend([1000.0; 3]);
    burst.extend(vec![3200.0; 20]);
    burst.extend(vec![1500.0; 20]);
    let r = read_burst(&burst, 3050.0, 1500.0, &[]);
    assert_eq!(r.thermal_dips, 1, "the dip is logged");
    match r.end {
        Some(BurstEnd::Dropped { at }) => assert!((44..=46).contains(&at), "the burst runs past the dip to the real drop: {at}"),
        other => panic!("expected the real drop, got {other:?}"),
    }
}

#[test]
fn e18_like_flat_cache_then_post_0_65_gb_s_is_judged_on_its_own_levels() {
    let mut fill1 = fill_of(&[(60, 2800.0), (600, 650.0)]);
    let p = cache_profile(&fill1).unwrap();
    assert!((2750.0..2850.0).contains(&p.cache_mbps), "{p:?}");
    assert!((640.0..660.0).contains(&p.post_cache_mbps), "{p:?}");
    let mut burst = vec![2800.0; 40];
    burst.extend(vec![650.0; 20]);
    let r = read_burst(&burst, p.drop_line_mbps, p.floor_mbps, &[]);
    assert!(matches!(r.end, Some(BurstEnd::Dropped { at }) if (41..=43).contains(&at)), "{:?}", r.end);
    push_burst(&mut fill1, 1, &burst);
    let out = analyze_recovery(&fill1, &cfg_one_burst(), &[], false);
    assert_eq!(out[0].outcome, "recovered_then_dropped");
    let frac = out[0].recovered_vs_fill_cache.expect("the burst came back and dropped");
    assert!((0.6..0.75).contains(&frac), "the burst's recovered bytes against the fill's cache: {frac}");
}

#[test]
fn analyze_reports_the_new_fields_and_the_share_of_the_fill_cache() {
    let mut samples = fill_of(&[(60, 4600.0), (100, 3300.0), (300, 1500.0), (20, 800.0)]);
    let p = cache_profile(&samples).unwrap();
    assert!((p.post_cache_mbps - 1500.0).abs() < 1.0, "{p:?}");
    let expected_cache_bytes = (60.0 * 4600.0 + 98.0 * 3300.0) * MB;
    let cache_bytes = p.cache_bytes.unwrap() as f64;
    assert!((cache_bytes / expected_cache_bytes - 1.0).abs() < 0.05, "fill cache bytes {cache_bytes} vs {expected_cache_bytes}");
    let mut burst = vec![3200.0; 50];
    burst.extend(vec![1500.0; 20]);
    push_burst(&mut samples, 1, &burst);
    let out = analyze_recovery(&samples, &cfg_one_burst(), &[], false);
    let b = &out[0];
    assert_eq!(b.outcome, "recovered_then_dropped");
    assert!((b.start_mbps - 3200.0).abs() < 1.0);
    assert!((b.post_cache_mbps - 1500.0).abs() < 1.0);
    assert!((b.drop_line_mbps - p.drop_line_mbps).abs() < 1e-6);
    assert_eq!(b.thermal_dips, 0);
    let frac = b.recovered_vs_fill_cache.unwrap();
    assert!((0.25..0.31).contains(&frac), "about 52 s at 3.2 GB/s against the fill's cache: {frac}");
    assert!(b.recovered_bytes.unwrap() as f64 / GB > 100.0);
}

#[test]
fn a_full_drive_burst_on_a_middle_tier_writes_until_that_tier_drops() {
    // A sustained intermediate tier after idle is below the first-to-last tier midpoint.
    let fill1 = fill_of(&[(60, 4700.0), (480, 3300.0), (150, 1500.0)]);
    let p = cache_profile(&fill1).unwrap();
    assert!(p.drop_line_mbps > 3800.0, "the post-cache median lands on the middle tier: {p:?}");
    assert!((1400.0..1600.0).contains(&p.floor_mbps), "the floor is the lowest tier: {p:?}");
    let mut burst: Vec<f64> = (0..40).map(|i| if i % 2 == 0 { 3800.0 } else { 3600.0 }).collect();
    burst.extend(vec![1500.0; 20]);
    let r = read_burst(&burst, p.drop_line_mbps, p.floor_mbps, &[]);
    assert!(r.start_mbps < p.drop_line_mbps, "starts under the drop line: {r:?}");
    assert!(matches!(r.end, Some(BurstEnd::PartialDropped { at }) if (40..=43).contains(&at)), "writes past 10 s to the tier's drop: {r:?}");
    assert!(r.line_mbps > p.floor_mbps && r.line_mbps < r.start_mbps, "{r:?}");
    let mut samples = fill1.clone();
    push_burst(&mut samples, 1, &burst);
    let out = analyze_recovery(&samples, &cfg_one_burst(), &[], false);
    assert_eq!(out[0].outcome, "partly_recovered_then_dropped");
    assert!(out[0].recovered_bytes.unwrap() > 0);
    assert!(out[0].burst_line_mbps > 0.0);
}

#[test]
fn a_burst_is_not_judged_before_five_written_seconds() {
    let r = read_burst(&[1500.0, 1500.0, 1500.0], 3100.0, 1500.0, &[]);
    assert_eq!(r.end, None);
}

#[test]
fn the_floor_of_a_flat_two_tier_fill_is_its_post_cache_speed() {
    let p = cache_profile(&fill_of(&[(60, 2800.0), (600, 650.0)])).unwrap();
    assert!((640.0..660.0).contains(&p.floor_mbps), "{p:?}");
}

#[test]
fn a_burst_writes_through_its_tier_drop_until_it_is_back_at_the_floor_then_stops() {
    // A recovery burst writes until the speed degrades back to the low sustained speed, then the next idle starts.
    let fill1 = fill_of(&[(60, 6800.0), (480, 4000.0), (150, 1600.0)]);
    let p = cache_profile(&fill1).unwrap();
    // 30 s at 3.7 GB/s, 40 s at a 2.6 GB/s step between tiers, then the 1.6 GB/s floor.
    let mut burst = vec![3700.0; 30];
    burst.extend(vec![2600.0; 40]);
    let mid = read_burst(&burst, p.drop_line_mbps, p.floor_mbps, &[]);
    assert!(mid.tier_drop_at.is_some(), "the middle tier dropped: {mid:?}");
    assert_eq!(mid.end, None, "still above the floor, so the burst keeps writing: {mid:?}");
    burst.extend(vec![1600.0; 30]);
    let r = read_burst(&burst, p.drop_line_mbps, p.floor_mbps, &[]);
    let at = r.floor_at.expect("back at the floor");
    assert!((70..=80).contains(&at), "stops once back at the floor, not at the tier drop: {r:?}");
    assert!(matches!(r.end, Some(BurstEnd::PartialDropped { .. })), "{r:?}");
    let mut samples = fill1.clone();
    push_burst(&mut samples, 1, &burst);
    let out = analyze_recovery(&samples, &cfg_one_burst(), &[], false);
    assert!(out[0].back_at_floor_bytes.unwrap() > out[0].recovered_bytes.unwrap());
}

#[test]
fn a_thermal_dip_to_near_zero_on_the_middle_tier_is_not_the_floor() {
    let fill1 = fill_of(&[(60, 6800.0), (480, 4000.0), (150, 1600.0)]);
    let p = cache_profile(&fill1).unwrap();
    // G:'s fill: about every 25 s the speed fell to near 0 for 4 s at 72 C, then came back to 4 GB/s.
    let mut burst = Vec::new();
    for _ in 0..6 {
        burst.extend(vec![3800.0; 21]);
        burst.extend(vec![80.0; 4]);
    }
    let r = read_burst(&burst, p.drop_line_mbps, p.floor_mbps, &[]);
    assert_eq!(r.end, None, "thermal dips never end the burst: {r:?}");
    assert_eq!(r.floor_at, None, "{r:?}");
}

/// Heat-limited flags for `len` seconds, true from `from` up to `to` (exclusive).
fn hot_range(len: usize, from: usize, to: usize) -> Vec<bool> {
    (0..len).map(|i| i >= from && i < to).collect()
}

#[test]
fn hot_mask_is_all_false_without_a_limit_or_samples() {
    assert_eq!(hot_mask(&[Some(90.0), None, Some(120.0)], None), vec![false, false, false]);
    assert!(hot_mask(&[], Some(70.0)).is_empty());
}

#[test]
fn hot_mask_counts_at_the_limit_and_holds_for_hot_hold_seconds_after_it_cools() {
    let mut temps = vec![Some(60.0), Some(70.0)];
    temps.extend(std::iter::repeat_n(Some(60.0), 14));
    let m = hot_mask(&temps, Some(70.0));
    assert!(!m[0], "under the limit before any heat");
    assert!(m[1..=1 + HOT_HOLD_S].iter().all(|h| *h), "at the limit, then held for HOT_HOLD_S seconds: {m:?}");
    assert!(!m[2 + HOT_HOLD_S..].iter().any(|h| *h), "the hold ends after HOT_HOLD_S seconds: {m:?}");
    assert_eq!(hot_mask(&[Some(69.9)], Some(70.0)), vec![false], "just under the limit is not heat");
}

#[test]
fn hot_mask_holds_through_a_missing_temperature_and_a_missing_one_alone_is_not_heat() {
    assert_eq!(hot_mask(&[Some(75.0), None, None], Some(70.0)), vec![true, true, true]);
    assert_eq!(hot_mask(&[None, None], Some(70.0)), vec![false, false]);
}

#[test]
fn a_drop_while_heat_limited_is_not_a_tier_drop() {
    // 20 s at 3200, 20 s at 1000 that are all heat-limited (indices 20..40), then 30 s at 1500 on a cool drive.
    let mut burst = vec![3200.0; 20];
    burst.extend(vec![1000.0; 20]);
    burst.extend(vec![1500.0; 30]);
    let cool = read_burst(&burst, 3050.0, 1500.0, &[]);
    assert_eq!(cool.tier_drop_at, Some(22), "control: with no heat the drop is at 22");
    let r = read_burst(&burst, 3050.0, 1500.0, &hot_range(burst.len(), 20, 40));
    assert_eq!(r.tier_drop_at, Some(40), "the drop is counted from the first cool second");
    assert_eq!(r.hot_s, 20);
    assert_eq!(r.end, Some(BurstEnd::Dropped { at: 40 }), "{r:?}");
}

#[test]
fn a_round_under_its_line_while_heat_limited_for_thirty_seconds_ends_as_thermal() {
    // 20 s at 3200, then 40 s at 1000, every second heat-limited. The smoothed speed is under the line from index 22.
    let mut burst = vec![3200.0; 20];
    burst.extend(vec![1000.0; 40]);
    let r = read_burst(&burst, 3050.0, 1500.0, &hot_range(burst.len(), 20, 60));
    assert_eq!(r.end, Some(BurstEnd::Thermal { at: 22 }), "{r:?}");
    assert_eq!(r.hot_s, 40);
    assert_eq!(r.tier_drop_at, None);
    assert_eq!(r.floor_at, None);
}

#[test]
fn a_under_the_line_spell_shorter_than_the_thermal_hold_is_not_thermal() {
    // Same speeds, but the heat stops at index 49 (29 s under the line while hot): the round is a cool drop, not thermal.
    let mut burst = vec![3200.0; 20];
    burst.extend(vec![1000.0; 30]);
    burst.extend(vec![1500.0; 20]);
    let r = read_burst(&burst, 3050.0, 1500.0, &hot_range(burst.len(), 20, 49));
    assert!(!matches!(r.end, Some(BurstEnd::Thermal { .. })), "{r:?}");
    assert_eq!(r.tier_drop_at, Some(49), "{r:?}");
}

#[test]
fn a_cool_drop_after_a_short_heat_spell_still_ends_dropped_then_floor() {
    // 20 s at 3200, 6 heat-limited seconds at 1000 (indices 20..26), then 1000 on a cool drive: the drop is the first cool second.
    let mut burst = vec![3200.0; 20];
    burst.extend(vec![1000.0; 30]);
    burst.extend(vec![1500.0; 20]);
    let r = read_burst(&burst, 3050.0, 1500.0, &hot_range(burst.len(), 20, 26));
    assert_eq!(r.tier_drop_at, Some(26), "{r:?}");
    assert_eq!(r.end, Some(BurstEnd::Dropped { at: 26 }), "{r:?}");
    assert!(r.floor_at.is_some(), "and then it reaches the floor: {r:?}");
}

#[test]
fn a_heat_limited_round_is_outcome_thermal_limited_with_the_bytes_it_reached() {
    let mut samples = fill_of(&[(60, 4600.0), (100, 3300.0), (300, 1500.0), (20, 800.0)]);
    let mut burst = vec![3200.0; 20];
    burst.extend(vec![1000.0; 40]);
    push_burst(&mut samples, 1, &burst);
    for s in samples.iter_mut().filter(|s| s.burst == Some(1)) {
        s.temp_c = Some(75.0);
    }
    let cfg = ProfileConfig { recovery_gaps_s: vec![30], thermal_limit_c: Some(70.0), ..ProfileConfig::default() };
    let out = analyze_recovery(&samples, &cfg, &[], false);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].outcome, "thermal_limited");
    assert_eq!(out[0].recovered_bytes, None, "a thermal round reports no recovered bytes");
    // The thermal start is second 22: 20 s at 3200 MB/s and 2 s at 1000 MB/s were written before it.
    assert_eq!(out[0].thermal_at_bytes, Some((66_000.0 * MB) as u64));
}

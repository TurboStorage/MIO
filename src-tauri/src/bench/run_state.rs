//! Burst run state collector (PLAN-burst-time-limits item 3): pure builders for the conditions a burst run records so a cache
//! figure is never shown without them. No I/O here: the runner reads the numbers (`disk_identity::disk_bytes_for_letter`,
//! `manifest::linux_disk_bytes_from`, the volume's free space, the drive temperature) and passes them in. Anything not read
//! stays None, which reads as "not recorded", never as zero or "off".

use super::result::{BurstRowState, BurstRunState};

/// Plausible drive temperature range, degrees C. A reading outside it is a bad read and is dropped, not clamped.
const TEMP_MIN_C: f64 = -40.0;
const TEMP_MAX_C: f64 = 150.0;

/// Numbers the runner already read at the start (and end) of a burst run. All optional.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RunStateInputs {
    pub volume_total_bytes: Option<u64>,
    pub volume_free_bytes: Option<u64>,
    pub disk_bytes: Option<u64>,
    pub trim_ran: Option<bool>,
    pub temp_c_start: Option<f64>,
    pub temp_c_end: Option<f64>,
}

/// Used share of a volume in percent (0 to 100). None when the total is 0 or the free space exceeds the total (an
/// inconsistent read); never a guess.
pub fn fill_pct(total: u64, free: u64) -> Option<f64> {
    if total == 0 || free > total {
        return None;
    }
    Some((total - free) as f64 / total as f64 * 100.0)
}

fn temp(v: Option<f64>) -> Option<f64> {
    v.filter(|t| t.is_finite() && (TEMP_MIN_C..=TEMP_MAX_C).contains(t))
}

/// Builds the run's state record from numbers already read. A zero size is a failed read and becomes None; the raw volume
/// numbers are kept as read even when they are inconsistent (the fill percent is then None).
pub fn build_run_state(i: &RunStateInputs) -> BurstRunState {
    let total = i.volume_total_bytes.filter(|&v| v > 0);
    let fill = match (i.volume_total_bytes, i.volume_free_bytes) {
        (Some(t), Some(f)) => fill_pct(t, f),
        _ => None,
    };
    BurstRunState {
        volume_total_bytes: total,
        volume_free_bytes: if total.is_some() { i.volume_free_bytes } else { None },
        fill_pct: fill,
        disk_bytes: i.disk_bytes.filter(|&v| v > 0),
        trim_ran: i.trim_ran,
        temp_c_start: temp(i.temp_c_start),
        temp_c_end: temp(i.temp_c_end),
    }
}

/// The row state known before a row runs: the run's bytes written so far (prep fill included) and the idle seconds since its
/// last write. A negative or non-finite idle is dropped.
pub fn row_state_before(bytes_written_before_row: u64, idle_secs_before_row: f64) -> BurstRowState {
    BurstRowState {
        bytes_written_before_row: Some(bytes_written_before_row),
        idle_secs_before_row: Some(idle_secs_before_row).filter(|s| s.is_finite() && *s >= 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    #[test]
    fn fill_pct_is_the_used_share() {
        assert_eq!(fill_pct(2000 * GB, 1760 * GB), Some(12.0));
        assert_eq!(fill_pct(100, 100), Some(0.0));
        assert_eq!(fill_pct(100, 0), Some(100.0));
    }

    #[test]
    fn fill_pct_refuses_a_zero_total_and_an_inconsistent_read() {
        assert_eq!(fill_pct(0, 0), None);
        assert_eq!(fill_pct(100, 101), None);
    }

    #[test]
    fn build_keeps_every_number_it_was_given() {
        let s = build_run_state(&RunStateInputs {
            volume_total_bytes: Some(2000 * GB),
            volume_free_bytes: Some(1760 * GB),
            disk_bytes: Some(2000 * GB),
            trim_ran: Some(false),
            temp_c_start: Some(38.0),
            temp_c_end: Some(52.5),
        });
        assert_eq!(s.volume_total_bytes, Some(2000 * GB));
        assert_eq!(s.volume_free_bytes, Some(1760 * GB));
        assert_eq!(s.fill_pct, Some(12.0));
        assert_eq!(s.disk_bytes, Some(2000 * GB));
        assert_eq!(s.trim_ran, Some(false));
        assert_eq!((s.temp_c_start, s.temp_c_end), (Some(38.0), Some(52.5)));
    }

    #[test]
    fn nothing_read_is_nothing_recorded() {
        assert_eq!(build_run_state(&RunStateInputs::default()), BurstRunState::default());
    }

    #[test]
    fn a_zero_size_or_a_bad_temperature_is_dropped_not_kept() {
        let s = build_run_state(&RunStateInputs {
            volume_total_bytes: Some(0),
            volume_free_bytes: Some(5),
            disk_bytes: Some(0),
            temp_c_start: Some(f64::NAN),
            temp_c_end: Some(900.0),
            ..Default::default()
        });
        assert_eq!(s, BurstRunState::default());
    }

    #[test]
    fn inconsistent_volume_numbers_keep_the_raw_values_and_no_percent() {
        let s = build_run_state(&RunStateInputs { volume_total_bytes: Some(100), volume_free_bytes: Some(200), ..Default::default() });
        assert_eq!((s.volume_total_bytes, s.volume_free_bytes, s.fill_pct), (Some(100), Some(200), None));
    }

    #[test]
    fn row_state_before_records_bytes_and_idle() {
        let r = row_state_before(8 * GB, 12.5);
        assert_eq!(r.bytes_written_before_row, Some(8 * GB));
        assert_eq!(r.idle_secs_before_row, Some(12.5));
        assert_eq!(row_state_before(0, -1.0).idle_secs_before_row, None);
        assert_eq!(row_state_before(0, f64::INFINITY).idle_secs_before_row, None);
    }

    #[test]
    fn an_empty_state_writes_no_keys_and_an_old_row_loads_without_one() {
        let v = serde_json::to_value(BurstRunState::default()).unwrap();
        assert_eq!(v, serde_json::json!({}));
        let v = serde_json::to_value(BurstRowState::default()).unwrap();
        assert_eq!(v, serde_json::json!({}));
        let old: super::super::result::TestResult = serde_json::from_value(serde_json::json!({"name":"o"})).unwrap();
        assert!(old.burst_run_state.is_none() && old.burst_row_state.is_none());
        let back = serde_json::to_value(&old).unwrap();
        assert!(back.get("burst_run_state").is_none() && back.get("burst_row_state").is_none());
    }

    #[test]
    fn a_state_round_trips_through_json() {
        let s = build_run_state(&RunStateInputs { volume_total_bytes: Some(10), volume_free_bytes: Some(5), trim_ran: Some(true), ..Default::default() });
        let back: BurstRunState = serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}

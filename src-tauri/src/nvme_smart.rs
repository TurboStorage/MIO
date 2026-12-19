//! The NVMe SMART / Health Information log page (02h): one decoder shared by the Linux admin passthrough and the
//! Windows storage query. Pure functions, no device access.

const LOG_BYTES: usize = 512;

#[derive(Debug, Clone, PartialEq)]
pub struct Smart {
    pub critical_warning: u8,
    pub temperature_c: i32,
    pub available_spare_pct: u8,
    pub spare_threshold_pct: u8,
    pub percent_used: u8,
    pub data_units_read: u128,
    pub data_units_written: u128,
    pub host_read_commands: u128,
    pub host_write_commands: u128,
    pub controller_busy_minutes: u128,
    pub power_cycles: u128,
    pub power_on_hours: u128,
    pub unsafe_shutdowns: u128,
    pub media_errors: u128,
    pub error_log_entries: u128,
    pub warning_temp_minutes: u32,
    pub critical_temp_minutes: u32,
    pub sensors_c: Vec<i32>,
}

impl Smart {
    /// Bytes read or written: a data unit is 1000 sectors of 512 bytes. None when the counter is nonsense (all-ones from a broken drive).
    pub fn bytes_read(&self) -> Option<u128> { self.data_units_read.checked_mul(512_000) }
    pub fn bytes_written(&self) -> Option<u128> { self.data_units_written.checked_mul(512_000) }
}

fn u128_le(b: &[u8]) -> u128 { let mut a = [0u8; 16]; a.copy_from_slice(&b[..16]); u128::from_le_bytes(a) }
fn kelvin(b: &[u8]) -> i32 { u16::from_le_bytes([b[0], b[1]]) as i32 - 273 }

pub fn parse_smart(b: &[u8]) -> Option<Smart> {
    if b.len() < LOG_BYTES { return None; }
    let sensors_c = (0..8).map(|i| u16::from_le_bytes([b[200 + 2 * i], b[201 + 2 * i]])).filter(|&k| k != 0).map(|k| k as i32 - 273).collect();
    Some(Smart {
        critical_warning: b[0], temperature_c: kelvin(&b[1..3]), available_spare_pct: b[3], spare_threshold_pct: b[4], percent_used: b[5],
        data_units_read: u128_le(&b[32..]), data_units_written: u128_le(&b[48..]),
        host_read_commands: u128_le(&b[64..]), host_write_commands: u128_le(&b[80..]),
        controller_busy_minutes: u128_le(&b[96..]), power_cycles: u128_le(&b[112..]), power_on_hours: u128_le(&b[128..]),
        unsafe_shutdowns: u128_le(&b[144..]), media_errors: u128_le(&b[160..]), error_log_entries: u128_le(&b[176..]),
        warning_temp_minutes: u32::from_le_bytes(b[192..196].try_into().ok()?), critical_temp_minutes: u32::from_le_bytes(b[196..200].try_into().ok()?),
        sensors_c,
    })
}

/// A run-record snapshot of a decoded log. `id_key`/`id` name the device in the raw block (controller name or drive).
pub fn to_snapshot(s: &Smart, id_key: &str, id: &str, now_ms: u64) -> crate::bench_schema::SmartSnapshot {
    let cap = |v: u128| u64::try_from(v).ok();
    crate::bench_schema::SmartSnapshot {
        at_ms: now_ms,
        temperature_c: Some(s.temperature_c as f64),
        percent_used: Some(s.percent_used as f64),
        data_units_read: cap(s.data_units_read),
        data_units_written: cap(s.data_units_written),
        power_on_hours: cap(s.power_on_hours),
        media_errors: cap(s.media_errors),
        critical_warning: Some(s.critical_warning as u32),
        raw: Some(serde_json::json!({
            id_key: id, "available_spare_pct": s.available_spare_pct, "unsafe_shutdowns": cap(s.unsafe_shutdowns),
            "host_read_commands": cap(s.host_read_commands), "host_write_commands": cap(s.host_write_commands),
            "warning_temp_minutes": s.warning_temp_minutes, "critical_temp_minutes": s.critical_temp_minutes, "sensors_c": s.sensors_c,
        })),
    }
}

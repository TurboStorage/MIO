//! Per-second drive telemetry during a run: NVMe SMART / Health log 02h (temperature, data units
//! read and written, host commands, media errors, thermal-management counts and times) and the OCP SMART / Health
//! Information Extended log C0h (physical media units written, for write amplification) when the drive advertises it.
//!
//! Every read is an NVMe Get Log Page (read-only) with Retain Asynchronous Event set, so the sampler does not clear an
//! event the OS is waiting for. Windows goes through IOCTL_STORAGE_QUERY_PROPERTY on a handle opened with no access
//! rights (`drive_thermal::win::log_page`); Linux through the admin passthrough ioctl (`profile_guard::nvme_admin_read`,
//! root needed) on the controller `linux_resolve` names. Each read runs under the drive-query gate (5 s limit; once one
//! hangs, the rest of the run skips drive queries). Nothing here writes to a device.
//!
//! Whether C0h exists is read from the Supported Log Pages log (00h) once per row. A drive that does not advertise it is
//! recorded as "not advertised" (never as zero). When 00h cannot be read, C0h is read once anyway and used only if it
//! answers with the OCP GUID; a C0h reply with another GUID is "C0h present, not OCP format" (see `ocp_state`). Write
//! amplification is otherwise "unknown" with the reason.
//!
//! Series length is not capped: every sample is appended to a JSON Lines file in the folder the host names (the app's
//! data folder, or beside the CLI's `--out`), flushed every few seconds. Memory stays bounded: the result keeps the
//! first and last samples, running minimum and maximum temperature, and a preview of at most `PREVIEW_CAP` points that
//! halves its resolution when it fills. The sampler runs on its own thread, outside the I/O loops and the timed window's
//! latency (see TIMING-CONTRACT.md "Drive telemetry").

use crate::drive_thermal::{parse_smart_thermal, ThermalSnapshot};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Log identifiers read here (NVMe Base 2.0 Figure 202; OCP Datacenter NVMe SSD spec, SMART-1).
pub const LID_SUPPORTED: u8 = 0x00;
pub const LID_HEALTH: u8 = 0x02;
pub const LID_OCP_SMART: u8 = 0xC0;
pub const LID_OCP_LATENCY_MONITOR: u8 = 0xC3;
/// Byte lengths of the reads: Supported Log Pages is 256 four-byte entries; log 02h and C0h are 512 bytes.
pub const LEN_SUPPORTED: usize = 1024;
pub const LEN_HEALTH: usize = 512;
pub const LEN_OCP: usize = 512;
/// Data Units Read and Written count thousands of 512-byte units (NVMe Base 2.0 Figure 207).
pub const DATA_UNIT_BYTES: u128 = 512_000;
/// One sample per second.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
/// The series file is flushed at least this often (and when the row ends).
pub const FLUSH_EVERY: Duration = Duration::from_secs(5);
/// Most points the in-memory preview keeps; it halves its resolution when it would hold more.
pub const PREVIEW_CAP: usize = 512;
/// How long `finish` waits for the sampler thread (one gated read is at most 5 s).
pub const FINISH_LIMIT: Duration = Duration::from_secs(15);
/// A series file no saved run names is deleted only once it is this old (a running row flushes every `FLUSH_EVERY`).
pub const PRUNE_MIN_AGE: Duration = Duration::from_secs(600);
/// Extension of a series file; names are `<run start ms>-row<NN>-try<N>.jsonl`.
pub const SERIES_EXT: &str = "jsonl";

/// OCP log C0h GUID, bytes 511:496 as stored: AFD514C97C6F4F9CA4F2BFEA2810AFC5h (OCP Datacenter NVMe SSD 2.7
/// SMART-28), little endian; the same bytes nvme-cli's OCP plugin checks (`ocp-smart-extended-log.c`, scao_guid).
pub const OCP_SMART_GUID: [u8; 16] = [0xC5, 0xAF, 0x10, 0x28, 0xEA, 0xBF, 0xF2, 0xA4, 0x9C, 0x4F, 0x6F, 0x7C, 0xC9, 0x14, 0xD5, 0xAF];

/// OCP log C3h (Latency Monitor) GUID, bytes 511:496 as stored: 927a7392-c665-4e0e-8862-2f0584c8e7d6
/// (OCP Datacenter NVMe SSD spec 2.5/2.7 Latency Monitor).
pub const OCP_LATENCY_MONITOR_GUID: [u8; 16] = [0xD6, 0xE7, 0xC8, 0x84, 0x05, 0x2F, 0x62, 0x88, 0x0E, 0x4E, 0x65, 0xC6, 0x92, 0x73, 0x7A, 0x92];

/// Decoded fields from OCP NVMe log page C3h (Latency Monitor, 512 bytes).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcpLatencyMonitor {
    pub feature_status: u8,
    pub active_bucket_counter: [u32; 4],
    pub static_bucket_counter: [u32; 4],
    pub log_page_version: u16,
}

/// Parses a 512-byte OCP C3h Latency Monitor log page, verifying its trailing GUID (bytes 496..512).
pub fn parse_ocp_latency_monitor(bytes: &[u8]) -> Option<OcpLatencyMonitor> {
    if bytes.len() < LEN_OCP || bytes[496..512] != OCP_LATENCY_MONITOR_GUID {
        return None;
    }
    let u32_at = |off: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes[off..off + 4].try_into().ok()?))
    };
    Some(OcpLatencyMonitor {
        feature_status: bytes[0],
        active_bucket_counter: [u32_at(4)?, u32_at(8)?, u32_at(12)?, u32_at(16)?],
        static_bucket_counter: [u32_at(436)?, u32_at(440)?, u32_at(444)?, u32_at(448)?],
        log_page_version: u16::from_le_bytes(bytes[494..496].try_into().ok()?),
    })
}

/// The OCP states stored in [`Telemetry::ocp`] (or "unreadable: <reason>").
pub const OCP_ADVERTISED: &str = "advertised";
pub const OCP_NOT_ADVERTISED: &str = "not advertised";
pub const OCP_NOT_READ: &str = "not read";
pub const OCP_NOT_OCP_FORMAT: &str = "C0h present, not OCP format";
pub const OCP_PRESENT_UNLISTED: &str = "present (00h unreadable; C0h answered with the OCP GUID)";

/// Counters above this are saved as decimal strings: a JSON number above 2^53 - 1 loses digits in the UI.
const JS_SAFE: u128 = (1 << 53) - 1;

/// A 128-bit counter in JSON: a number up to 2^53 - 1, a decimal string above (an all-FF field stays exact).
mod counter {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};

    pub fn ser<S: Serializer>(v: &Option<u128>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(x) if *x <= super::JS_SAFE => s.serialize_u64(*x as u64),
            Some(x) => s.serialize_str(&x.to_string()),
            None => s.serialize_none(),
        }
    }

    pub fn de<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u128>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum C {
            N(u64),
            S(String),
        }
        Option::<C>::deserialize(d)?
            .map(|c| match c {
                C::N(n) => Ok(n as u128),
                C::S(s) => s.parse::<u128>().map_err(D::Error::custom),
            })
            .transpose()
    }
}

/// The fields of one log 02h reply kept here. Thermal fields come from `drive_thermal::parse_smart_thermal` (one parser
/// for them in MapIO); the counters are 16-byte little-endian values (NVMe Base 2.0 Figure 207).
#[derive(Clone, Debug, PartialEq)]
pub struct Health {
    pub thermal: ThermalSnapshot,
    pub data_units_read: u128,
    pub data_units_written: u128,
    pub host_read_cmds: u128,
    pub host_write_cmds: u128,
    pub media_errors: u128,
    /// Format 2 (NVMe Base 2.x, SMART / Health Information log): Available Spare (byte 3, %), Available Spare Threshold
    /// (4), Percentage Used (5), Controller Busy Time (96, minutes), Power Cycles (112), Power On Hours (128), Unsafe
    /// Shutdowns (144), Number of Error Information Log Entries (176), Temperature Sensors 1-8 (200.., Kelvin, 0 = not
    /// reported).
    pub available_spare: u8,
    pub available_spare_threshold: u8,
    pub percentage_used: u8,
    pub controller_busy_min: u128,
    pub power_cycles: u128,
    pub power_on_hours: u128,
    pub unsafe_shutdowns: u128,
    pub error_log_entries: u128,
    pub temp_sensors_k: [u16; 8],
}

fn le128(d: &[u8], at: usize) -> u128 {
    let mut v = [0u8; 16];
    v.copy_from_slice(&d[at..at + 16]);
    u128::from_le_bytes(v)
}

/// Parses NVMe log 02h (512 bytes). A short page is refused: no field is guessed.
pub fn parse_health(d: &[u8]) -> Result<Health, String> {
    if d.len() < LEN_HEALTH {
        return Err(format!("the health log (02h) is {} bytes, expected {LEN_HEALTH}", d.len()));
    }
    let thermal = parse_smart_thermal(d).ok_or("the health log (02h) has no thermal fields")?;
    let mut temp_sensors_k = [0u16; 8];
    for (i, t) in temp_sensors_k.iter_mut().enumerate() {
        *t = u16::from_le_bytes([d[200 + 2 * i], d[201 + 2 * i]]);
    }
    Ok(Health {
        thermal,
        data_units_read: le128(d, 32),
        data_units_written: le128(d, 48),
        host_read_cmds: le128(d, 64),
        host_write_cmds: le128(d, 80),
        media_errors: le128(d, 160),
        available_spare: d[3],
        available_spare_threshold: d[4],
        percentage_used: d[5],
        controller_busy_min: le128(d, 96),
        power_cycles: le128(d, 112),
        power_on_hours: le128(d, 128),
        unsafe_shutdowns: le128(d, 144),
        error_log_entries: le128(d, 176),
        temp_sensors_k,
    })
}

/// Whether the Supported Log Pages log (00h) lists `lid`: LSUPP, bit 0 of the 4-byte entry at byte `lid * 4` (NVMe
/// Base 2.0 Figure 205). A page too short for that entry is an error, not a "no".
pub fn lid_supported(d: &[u8], lid: u8) -> Result<bool, String> {
    let at = lid as usize * 4;
    if d.len() < at + 4 {
        return Err(format!("the supported log pages log (00h) is {} bytes, too short for log {lid:02X}h", d.len()));
    }
    Ok(d[at] & 1 == 1)
}

/// The OCP C0h fields kept: Physical Media Units Written (bytes 15:0, "the number of bytes written to the media",
/// OCP Datacenter NVMe SSD Specification 2.7 SMART-1) and Read (31:16, SMART-2), and the Log Page Version (495:494,
/// SMART-27, 0006h in 2.7), kept raw. Read from the Flash Library copy of the 2.7 document.
#[derive(Clone, Debug, PartialEq)]
pub struct OcpSmart {
    pub physical_written: u128,
    pub physical_read: u128,
    pub version: u16,
}

/// Parses log C0h. Refused when short or when the GUID (511:496) is not the OCP one: C0h is in the vendor range, and a
/// drive may use it for something else.
pub fn parse_ocp_smart(d: &[u8]) -> Result<OcpSmart, String> {
    if d.len() < LEN_OCP {
        return Err(format!("log C0h is {} bytes, expected {LEN_OCP}", d.len()));
    }
    if d[496..512] != OCP_SMART_GUID {
        let hex: String = d[496..512].iter().map(|b| format!("{b:02X}")).collect();
        return Err(format!("log C0h carries GUID bytes {hex}, not the OCP SMART extended log's"));
    }
    Ok(OcpSmart { physical_written: le128(d, 0), physical_read: le128(d, 16), version: u16::from_le_bytes([d[494], d[495]]) })
}

/// Write amplification between two readings: physical bytes over host bytes (host = data units written x 512,000).
/// Unknown (with the reason) when either counter went backward, the host wrote nothing, or the physical counter did not
/// move: some drives update it only every few minutes, so "no change" is not a WA of zero.
pub fn write_amplification(phys0: u128, phys1: u128, host0: u128, host1: u128) -> Result<f64, String> {
    if phys1 < phys0 {
        return Err("the drive's physical media counter went backward".into());
    }
    if host1 < host0 {
        return Err("the host data units written counter went backward".into());
    }
    if host1 == host0 {
        return Err("the host wrote nothing between the two readings".into());
    }
    if phys1 == phys0 {
        return Err("the physical media counter did not move (some drives update it only every few minutes): write amplification unknown, not zero".into());
    }
    let host = (host1 - host0).checked_mul(DATA_UNIT_BYTES).ok_or("the host byte count does not fit")?;
    Ok((phys1 - phys0) as f64 / host as f64)
}

/// CDW10 of a Get Log Page on Linux: NUMDL (dwords minus one, bits 31:16), RAE (bit 15), LID (7:0); NVMe Base 2.0
/// Figure 197. `len` is a multiple of 4 from 4 to 256 KiB (NUMDU, CDW11, stays 0).
pub fn get_log_cdw10(lid: u8, len: usize, rae: bool) -> u32 {
    debug_assert!(len >= 4 && len.is_multiple_of(4) && len <= 4 << 16);
    (((len / 4 - 1) as u32) << 16) | ((rae as u32) << 15) | lid as u32
}

/// One second of telemetry. A field the drive did not answer is absent, never zero.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Sample {
    /// Seconds since the sampler started, and the wall clock (ms since 1970) of the reading, to line it up with the
    /// result's measured window (`start_ms`, `end_ms`).
    pub t_s: f64,
    pub at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub critical_warning: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub data_units_read: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub data_units_written: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub host_read_cmds: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub host_write_cmds: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub media_errors: Option<u128>,
    /// Minutes at or above WCTEMP and CCTEMP; thermal-management transition counts and seconds (TMT1, TMT2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wctt_min: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cctt_min: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmt1_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmt2_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmt1_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmt2_s: Option<u32>,
    /// OCP physical media bytes written (only when C0h is advertised and answered with the OCP GUID).
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub physical_written: Option<u128>,
    /// Write amplification since the previous sample that had both counters; absent when unknown (see
    /// `write_amplification`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wa_interval: Option<f64>,
    /// Format 2: more log 02h fields (see `Health`), flat so the series reader sees each as a column. Temperature sensors
    /// are in degrees C, absent when the drive reports 0 (not implemented).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_spare: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_spare_threshold: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percentage_used: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub controller_busy_min: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub power_cycles: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub power_on_hours: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub unsafe_shutdowns: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "counter::ser", deserialize_with = "counter::de")]
    pub error_log_entries: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp1_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp2_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp3_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp4_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp5_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp6_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp7_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp8_c: Option<f64>,
    /// Why a read of this second failed (the fields it would have given are then absent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_error: Option<String>,
}

/// The telemetry of one row (one attempt of a test: its warm-up, passes and the gaps between them).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Telemetry {
    /// "sampled", or "unavailable: <reason>" when the first log 02h read failed (no samples, no file).
    pub status: String,
    /// OCP_ADVERTISED, OCP_NOT_ADVERTISED, OCP_NOT_READ, or "unreadable: <reason>".
    pub ocp: String,
    pub interval_ms: u64,
    /// Wall clock of the sampler's start, ms since 1970.
    pub start_ms: u64,
    /// Samples taken (every one is a line of `file`, unless `file_error` says the file stopped).
    pub samples: u64,
    /// Log reads that failed after the first.
    pub read_errors: u64,
    /// The series file's name in the run's telemetry folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Why the series file could not be opened or written (the samples after it are only in the preview).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first: Option<Sample>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<Sample>,
    /// Lowest and highest composite temperature over every sample (not only the preview's).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_min_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_max_c: Option<f64>,
    /// Write amplification over the row (first to last sample with both counters); absent when unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wa_row: Option<f64>,
    /// Why `wa_row` is absent, in plain words (set whenever it is absent).
    pub wa_note: String,
    /// The drive under a raw target reported another serial at the end: the series is not this drive's alone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub drive_changed: bool,
    /// The raw log 02h pages of the first and last sample, hex, so a decoder change can re-read them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_first_hex: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health_last_hex: Option<String>,
    /// Every `preview_stride`-th sample, at most `PREVIEW_CAP` of them, for the chart.
    pub preview_stride: u64,
    pub preview: Vec<Sample>,
}

/// The row's per-second drive temperature for `BenchResultV3::thermals`: the telemetry preview samples (every
/// `preview_stride`-th one) that carry a temperature and fall inside the measured window, `t_ms` counted from the window's
/// start. Empty when the row had no telemetry (`drive_telemetry` off) or no window. The same on Windows and Linux. Pure.
pub fn thermal_series(t: Option<&Telemetry>, start_ms: Option<u64>, end_ms: Option<u64>) -> Vec<crate::bench_schema::ThermalSample> {
    let (Some(t), Some(a), Some(b)) = (t, start_ms, end_ms) else { return Vec::new() };
    t.preview
        .iter()
        .filter(|s| s.at_ms >= a && s.at_ms <= b)
        .filter_map(|s| s.temp_c.map(|c| crate::bench_schema::ThermalSample { t_ms: s.at_ms - a, temp_c: c, source: "nvme-log-02h".into() }))
        .collect()
}

/// The read-only log source the sampler uses: the platform reader in production, a fake in tests.
pub trait LogSource: Send {
    /// Get Log Page `lid`, `len` bytes, read-only.
    fn log(&self, lid: u8, len: usize) -> Result<Vec<u8>, String>;
    /// The serial the drive behind this source reports now (None when it cannot be read).
    fn serial(&self) -> Option<String> {
        None
    }
    /// The Identify Namespace page of namespace 1, read-only (None when it cannot be read).
    fn namespace(&self) -> Option<Vec<u8>> {
        None
    }
    /// The Identify Controller page, read-only (None when it cannot be read).
    fn controller(&self) -> Option<Vec<u8>> {
        None
    }
}

/// Where the samples go: the series file's name and a writer for its lines.
pub struct SeriesOut {
    pub name: String,
    pub w: Box<dyn Write + Send>,
}

/// Keeps every `stride`-th sample, at most `PREVIEW_CAP`; when full it drops every other point and doubles the stride.
#[derive(Default)]
struct Preview {
    stride: u64,
    n: u64,
    pts: Vec<Sample>,
}

impl Preview {
    fn push(&mut self, s: &Sample) {
        if self.stride == 0 {
            self.stride = 1;
        }
        if self.n.is_multiple_of(self.stride) {
            self.pts.push(s.clone());
            if self.pts.len() > PREVIEW_CAP {
                let mut i = 0usize;
                self.pts.retain(|_| {
                    i += 1;
                    i % 2 == 1
                });
                self.stride *= 2;
            }
        }
        self.n += 1;
    }
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn wall_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn same_serial(a: Option<&str>, b: &str) -> bool {
    a.is_some_and(|a| a.trim().eq_ignore_ascii_case(b.trim()))
}

/// What a serial re-read says about the drive.
#[derive(Clone, Copy, PartialEq)]
enum Identity {
    Same,
    /// Another serial was read: another drive.
    Other,
    /// The serial could not be read (no answer, or the drive-query gate is closed): unknown, not another drive.
    Unread,
}

fn identity(src: &dyn LogSource, expect: Option<&str>) -> Identity {
    let Some(e) = expect else { return Identity::Same };
    match src.serial() {
        None => Identity::Unread,
        Some(s) if same_serial(Some(&s), e) => Identity::Same,
        Some(_) => Identity::Other,
    }
}

/// What the sampler is given besides the source.
pub struct SamplerArgs {
    pub interval: Duration,
    /// A raw target's gated serial: checked before the first read and after the last.
    pub expect_serial: Option<String>,
    /// Opens the series file; called once, after the first log 02h read succeeds.
    pub open: Box<dyn FnOnce() -> Result<SeriesOut, String> + Send>,
    /// Called with every sample (the live view).
    pub on_sample: Arc<dyn Fn(&Sample) + Send + Sync>,
}

/// One C0h read at the start: Ok(true) when it carries the OCP GUID, Ok(false) for another GUID, Err when it was not
/// answered (or answered short).
fn probe_c0(src: &dyn LogSource) -> Result<bool, String> {
    let d = src.log(LID_OCP_SMART, LEN_OCP)?;
    if d.len() < LEN_OCP {
        return Err(format!("log C0h is {} bytes, expected {LEN_OCP}", d.len()));
    }
    Ok(d[496..512] == OCP_SMART_GUID)
}

/// The OCP state to record and whether C0h is read every second:
/// - 00h does not list C0h: "not advertised", C0h is never read;
/// - 00h lists it: one C0h read; another GUID gives "C0h present, not OCP format" (not read again), otherwise
///   "advertised" (a failed second then records its own error);
/// - 00h cannot be read (an E18, the Rocket 4 Plus, answers "Incorrect function" for it on Windows): one C0h read anyway, a
///   standard Get Log Page; the OCP GUID gives "present (00h unreadable)", another GUID "not OCP format", no answer
///   "unreadable: 00h: ...; C0h: ...".
fn ocp_state(src: &dyn LogSource) -> (String, bool) {
    let listed = src.log(LID_SUPPORTED, LEN_SUPPORTED).and_then(|d| lid_supported(&d, LID_OCP_SMART));
    if listed == Ok(false) {
        return (OCP_NOT_ADVERTISED.into(), false);
    }
    match (listed, probe_c0(src)) {
        (_, Ok(false)) => (OCP_NOT_OCP_FORMAT.into(), false),
        (Err(_), Ok(true)) => (OCP_PRESENT_UNLISTED.into(), true),
        (Err(e0), Err(e1)) => (format!("unreadable: 00h: {e0}; C0h: {e1}"), false),
        _ => (OCP_ADVERTISED.into(), true),
    }
}

/// Runs the sampler until `stop` is raised: log 02h first (a drive that does not answer gets one "unavailable" record
/// and no samples), the supported-log read once, then one sample every `interval`. Never returns an error.
pub fn run_sampler(src: &dyn LogSource, stop: &AtomicBool, args: SamplerArgs) -> Telemetry {
    let start = Instant::now();
    let mut t = Telemetry { interval_ms: args.interval.as_millis() as u64, start_ms: wall_ms(), ocp: OCP_NOT_READ.into(), ..Default::default() };
    if let Some(e) = &args.expect_serial {
        let why = match identity(src, Some(e)) {
            Identity::Same => None,
            Identity::Other => Some(format!("the drive does not report the gated serial {e}")),
            Identity::Unread => Some(format!("the drive's serial could not be read, so it is not known to be {e}")),
        };
        if let Some(why) = why {
            t.status = format!("unavailable: {why}");
            t.wa_note = "no telemetry was read: write amplification is unknown".into();
            return t;
        }
    }
    let first_page = match src.log(LID_HEALTH, LEN_HEALTH).and_then(|d| parse_health(&d).map(|h| (d, h))) {
        Ok(x) => x,
        Err(e) => {
            t.status = format!("unavailable: {e}");
            t.wa_note = "the health log could not be read: write amplification is unknown".into();
            return t;
        }
    };
    t.status = "sampled".into();
    let (ocp, ocp_on) = ocp_state(src);
    t.ocp = ocp;
    if !ocp_on {
        t.wa_note = match t.ocp.as_str() {
            OCP_NOT_ADVERTISED => "the drive does not advertise OCP log C0h (not in its supported log pages): write amplification is unknown, not zero".into(),
            OCP_NOT_OCP_FORMAT => "log C0h answered, but not in the OCP format (another GUID): write amplification is unknown".into(),
            _ => "neither the supported log pages (00h) nor log C0h could be read: write amplification is unknown".into(),
        };
    }
    let mut out = match (args.open)() {
        Ok(o) => {
            t.file = Some(o.name);
            Some(o.w)
        }
        Err(e) => {
            t.file_error = Some(e);
            None
        }
    };
    let mut last_flush = Instant::now();
    let mut preview = Preview::default();
    // (physical bytes, host data units) of the first and previous sample that had both.
    let mut first_pair: Option<(u128, u128)> = None;
    let mut prev_pair: Option<(u128, u128)> = None;
    let mut last_raw: Option<Vec<u8>> = None;
    let mut pending = Some(first_page);
    let mut k: u32 = 0;
    // Once `stop` is seen, one more sample is taken, so the series reaches the end of the row.
    let mut finishing = false;
    loop {
        let mut s = Sample { t_s: start.elapsed().as_secs_f64(), at_ms: wall_ms(), ..Default::default() };
        // The serial is re-read every second: another drive's counters are never put in this series, and a second
        // whose serial cannot be read is skipped (unknown), not called another drive.
        let id = if pending.is_none() { identity(src, args.expect_serial.as_deref()) } else { Identity::Same };
        let other_drive = id != Identity::Same;
        let read = match pending.take() {
            Some(x) => Ok(x),
            None if id == Identity::Other => {
                t.drive_changed = true;
                Err("the drive at this disk number reports another serial; not read".to_string())
            }
            None if id == Identity::Unread => Err("the drive's serial could not be read; not read this second".to_string()),
            None => src.log(LID_HEALTH, LEN_HEALTH).and_then(|d| parse_health(&d).map(|h| (d, h))),
        };
        match read {
            Ok((raw, h)) => {
                s.temp_c = h.thermal.temp_c();
                s.critical_warning = h.thermal.critical_warning;
                s.data_units_read = Some(h.data_units_read);
                s.data_units_written = Some(h.data_units_written);
                s.host_read_cmds = Some(h.host_read_cmds);
                s.host_write_cmds = Some(h.host_write_cmds);
                s.media_errors = Some(h.media_errors);
                s.available_spare = Some(h.available_spare);
                s.available_spare_threshold = Some(h.available_spare_threshold);
                s.percentage_used = Some(h.percentage_used);
                s.controller_busy_min = Some(h.controller_busy_min);
                s.power_cycles = Some(h.power_cycles);
                s.power_on_hours = Some(h.power_on_hours);
                s.unsafe_shutdowns = Some(h.unsafe_shutdowns);
                s.error_log_entries = Some(h.error_log_entries);
                let tc = |k: u16| (k != 0).then_some(k as f64 - 273.15);
                let ts = h.temp_sensors_k;
                (s.temp1_c, s.temp2_c, s.temp3_c, s.temp4_c) = (tc(ts[0]), tc(ts[1]), tc(ts[2]), tc(ts[3]));
                (s.temp5_c, s.temp6_c, s.temp7_c, s.temp8_c) = (tc(ts[4]), tc(ts[5]), tc(ts[6]), tc(ts[7]));
                s.wctt_min = h.thermal.wctt_min;
                s.cctt_min = h.thermal.cctt_min;
                s.tmt1_count = h.thermal.tmt1_count;
                s.tmt2_count = h.thermal.tmt2_count;
                s.tmt1_s = h.thermal.tmt1_s;
                s.tmt2_s = h.thermal.tmt2_s;
                if t.health_first_hex.is_none() {
                    t.health_first_hex = Some(hex(&raw));
                }
                last_raw = Some(raw);
            }
            Err(e) => {
                t.read_errors += 1;
                s.read_error = Some(format!("02h: {e}"));
            }
        }
        if ocp_on && !other_drive {
            match src.log(LID_OCP_SMART, LEN_OCP).and_then(|d| parse_ocp_smart(&d)) {
                Ok(o) => s.physical_written = Some(o.physical_written),
                Err(e) => {
                    t.read_errors += 1;
                    s.read_error = Some(match s.read_error.take() {
                        Some(prior) => format!("{prior}; C0h: {e}"),
                        None => format!("C0h: {e}"),
                    });
                }
            }
        }
        if let (Some(p), Some(d)) = (s.physical_written, s.data_units_written) {
            if let Some((pp, pd)) = prev_pair {
                s.wa_interval = write_amplification(pp, p, pd, d).ok();
            }
            first_pair.get_or_insert((p, d));
            prev_pair = Some((p, d));
        }
        if let Some(c) = s.temp_c {
            t.temp_min_c = Some(t.temp_min_c.map_or(c, |m| m.min(c)));
            t.temp_max_c = Some(t.temp_max_c.map_or(c, |m| m.max(c)));
        }
        if let Some(w) = out.as_mut() {
            let line = serde_json::to_string(&s).map_err(|e| e.to_string()).and_then(|l| writeln!(w, "{l}").map_err(|e| e.to_string()));
            let flushed = if last_flush.elapsed() >= FLUSH_EVERY {
                last_flush = Instant::now();
                w.flush().map_err(|e| e.to_string())
            } else {
                Ok(())
            };
            if let Err(e) = line.and(flushed) {
                t.file_error = Some(format!("writing the series file stopped after {} samples: {e}", t.samples));
                out = None;
            }
        }
        (args.on_sample)(&s);
        preview.push(&s);
        t.samples += 1;
        if t.first.is_none() {
            t.first = Some(s.clone());
        }
        t.last = Some(s);
        if finishing {
            break;
        }
        if stop.load(Ordering::SeqCst) {
            finishing = true;
            continue;
        }
        // Due times follow the start, so a slow read is caught up rather than shifting every later sample.
        k = k.saturating_add(1);
        let due = start + args.interval * k;
        while Instant::now() < due && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(due.saturating_duration_since(Instant::now()).min(Duration::from_millis(20)));
        }
        finishing = stop.load(Ordering::SeqCst);
    }
    if let Some(mut w) = out.take() {
        if let Err(e) = w.flush() {
            t.file_error = Some(format!("the last flush of the series file failed: {e}"));
        }
    }
    t.health_last_hex = last_raw.as_deref().map(hex);
    t.preview_stride = preview.stride.max(1);
    t.preview = preview.pts;
    if identity(src, args.expect_serial.as_deref()) == Identity::Other {
        t.drive_changed = true;
    }
    if ocp_on {
        match (first_pair, prev_pair) {
            _ if t.drive_changed => t.wa_note = "the drive reported another serial at the end of the row: write amplification is unknown".into(),
            (Some((p0, d0)), Some((p1, d1))) => match write_amplification(p0, p1, d0, d1) {
                Ok(v) => t.wa_row = Some(v),
                Err(e) => t.wa_note = format!("{e} (over the row)"),
            },
            _ => t.wa_note = "no sample had both the OCP physical counter and the host write count: write amplification is unknown".into(),
        }
    }
    t
}

/// The series file name of one attempt of one row.
pub fn series_name(run_tag: u64, row: usize, attempt: u32) -> String {
    format!("{run_tag}-row{row:02}-try{attempt}.{SERIES_EXT}")
}

/// The CLI's telemetry folder: `<out stem>-telemetry` beside the `--out` file.
pub fn dir_beside(out: &Path) -> PathBuf {
    let stem = out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "result".into());
    out.with_file_name(format!("{stem}-telemetry"))
}

/// Whether `name` is a series file name this module makes (prune never touches anything else).
pub fn is_series_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(&format!(".{SERIES_EXT}")) else { return false };
    let mut parts = stem.split('-');
    let (Some(tag), Some(row), Some(attempt), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return false };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(tag) && row.strip_prefix("row").is_some_and(digits) && attempt.strip_prefix("try").is_some_and(digits)
}

/// Whether `p` is a symbolic link, junction or other reparse point (FILE_ATTRIBUTE_REPARSE_POINT 0x400), not followed.
/// Local, because `settings` is built only with the GUI and `mapio-bench` must check this too.
fn is_link(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        std::fs::symlink_metadata(p).map(|m| m.file_attributes() & 0x400 != 0).unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
    }
}

/// Refuses a telemetry folder that is missing, cannot be created, is a link, or is on the volume under test (writing
/// the series there would add the sampler's writes to the measured drive). `same_volume` says whether `dir` and the
/// target share a volume. Called before any test I/O.
pub fn check_dir(dir: Option<&Path>, same_volume: impl Fn(&Path) -> Option<bool>) -> Result<PathBuf, String> {
    let dir = dir.ok_or("Refused: drive telemetry is on but no folder was given for its series files (the CLI needs --out; the series goes beside it).")?;
    if is_link(dir) {
        return Err(format!("Refused: the telemetry folder {} is a link; give the real folder.", dir.display()));
    }
    crate::history_io::ensure_dir(dir).map_err(|e| format!("Refused: the telemetry folder {} cannot be created: {e}", dir.display()))?;
    if is_link(dir) {
        return Err(format!("Refused: the telemetry folder {} is a link; give the real folder.", dir.display()));
    }
    let real = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    match same_volume(&real) {
        Some(false) => Ok(dir.to_path_buf()),
        Some(true) => Err(format!("Refused: the telemetry folder {} is on the drive under test; its writes would be measured. Keep the data folder (or --out) on another drive.", dir.display())),
        None => Err(format!("Refused: it cannot be told whether the telemetry folder {} is on the drive under test.", dir.display())),
    }
}

/// Tags of the runs in progress in this process: their series files are not in any saved run yet, so `prune` skips them.
static LIVE_TAGS: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());

/// A run's tag (the number its series names start with), unique in this process and held until dropped.
pub struct RunTag(pub u64);

impl RunTag {
    /// The current ms clock, or the next number after the newest live tag, so parallel group members never share one.
    pub fn new() -> RunTag {
        let mut g = LIVE_TAGS.lock().unwrap_or_else(|e| e.into_inner());
        let now = wall_ms();
        let tag = g.iter().copied().max().map_or(now, |m| now.max(m + 1));
        g.push(tag);
        RunTag(tag)
    }
}

impl Default for RunTag {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for RunTag {
    fn drop(&mut self) {
        LIVE_TAGS.lock().unwrap_or_else(|e| e.into_inner()).retain(|t| *t != self.0);
    }
}

#[cfg(test)]
fn tag_is_live(name: &str) -> bool {
    let tag = name.split('-').next().and_then(|t| t.parse::<u64>().ok());
    tag.is_some_and(|t| LIVE_TAGS.lock().unwrap_or_else(|e| e.into_inner()).contains(&t))
}

/// The Windows log source: Get Log Page on `\\.\PhysicalDriveN` through the protocol-specific query.
#[cfg(windows)]
struct WinLog {
    path: PathBuf,
    disk: u32,
}

#[cfg(windows)]
impl LogSource for WinLog {
    fn log(&self, lid: u8, len: usize) -> Result<Vec<u8>, String> {
        let disk = self.disk;
        crate::drive_thermal::run_gated(move || crate::drive_thermal::win::log_page(disk, lid, len)).unwrap_or_else(|| Err("skipped: a drive query hung earlier in this run, or this one took over 5 s".into()))
    }
    fn serial(&self) -> Option<String> {
        crate::drive_thermal::disk_serial(&self.path)
    }
    fn namespace(&self) -> Option<Vec<u8>> {
        let disk = self.disk;
        crate::drive_thermal::run_gated(move || crate::purge::namespace_page(disk).ok()).flatten()
    }
    fn controller(&self) -> Option<Vec<u8>> {
        let disk = self.disk;
        crate::drive_thermal::run_gated(move || crate::purge::controller_page(disk).ok()).flatten()
    }
}

/// The Linux log source: Get Log Page on the controller's character device through the admin passthrough ioctl.
#[cfg(target_os = "linux")]
struct LinuxLog {
    ctrl: String,
}

#[cfg(target_os = "linux")]
impl LogSource for LinuxLog {
    fn log(&self, lid: u8, len: usize) -> Result<Vec<u8>, String> {
        let ctrl = self.ctrl.clone();
        crate::drive_thermal::run_gated(move || crate::bench::profile_guard::nvme_admin_read(&ctrl, 0x02, 0xFFFF_FFFF, get_log_cdw10(lid, len, true), 0, len)).unwrap_or_else(|| Err("skipped: a drive query hung earlier in this run, or this one took over 5 s".into()))
    }
    fn serial(&self) -> Option<String> {
        let s = std::fs::read_to_string(Path::new("/sys/class/nvme").join(&self.ctrl).join("serial")).ok()?;
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    }
    fn namespace(&self) -> Option<Vec<u8>> {
        let ctrl = self.ctrl.clone();
        // Identify (06h), CNS 0, namespace 1.
        crate::drive_thermal::run_gated(move || crate::bench::profile_guard::nvme_admin_read(&ctrl, 0x06, 1, 0, 0, 4096)).and_then(Result::ok)
    }
    fn controller(&self) -> Option<Vec<u8>> {
        let ctrl = self.ctrl.clone();
        // Identify (06h), CNS 1.
        crate::drive_thermal::run_gated(move || crate::bench::profile_guard::nvme_admin_read(&ctrl, 0x06, 0, 1, 0, 4096)).and_then(Result::ok)
    }
}

/// The NVMe controller (`nvmeN`) behind device number `dev`, from the `sys_root` tree (`/sys`; a fixture in tests).
#[cfg(unix)]
pub(crate) fn linux_controller(sys_root: &Path, dev: u64) -> Result<String, String> {
    crate::bench::profile_guard::linux_resolve(sys_root, libc::major(dev), libc::minor(dev)).map(|d| d.controller)
}

/// The log source for the drive under `path` (a file, a folder, or a raw `\\.\PhysicalDriveN` / `/dev/nvme0n1`).
/// Refused in tests: a test never reads a live drive's log pages.
pub fn log_source_for(path: &Path) -> Result<Box<dyn LogSource>, String> {
    #[cfg(test)]
    if let Some(src) = TEST_SOURCE.with(|f| f.borrow().as_ref().map(|f| f())) {
        return Ok(src);
    }
    if cfg!(test) {
        let _ = path;
        return Err("tests make no log call to a drive".into());
    }
    #[cfg(windows)]
    {
        let p = path.to_path_buf();
        let disk = crate::drive_thermal::run_gated(move || crate::drive_thermal::win::disk_number(&p)).flatten().ok_or("the disk number of this target could not be found (not on one physical disk)")?;
        Ok(Box::new(WinLog { path: path.to_path_buf(), disk }))
    }
    #[cfg(target_os = "linux")]
    {
        let md = std::fs::metadata(path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
        // A raw target is a block node: its own device is st_rdev (st_dev would be devtmpfs); a file or folder is st_dev.
        let ctrl = linux_controller(Path::new("/sys"), crate::drive_temp::device_number(&md))?;
        Ok(Box::new(LinuxLog { ctrl }))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
        let _ = path;
        Err("drive telemetry is not available on this platform".into())
    }
}

#[cfg(test)]
thread_local! {
    /// Test-only: the log source the runner's sampler gets on this thread (a fake drive), and the answer of the
    /// same-volume check, so a run through `run_synced` can be tested without a drive.
    #[allow(clippy::type_complexity)] // the nested type is the stored shape; an alias would only move it
    pub(crate) static TEST_SOURCE: std::cell::RefCell<Option<Box<dyn Fn() -> Box<dyn LogSource>>>> = const { std::cell::RefCell::new(None) };
    pub(crate) static TEST_SAME_VOLUME: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether `dir` (the telemetry folder) is on the drive of `target` (a drive letter or folder, a file, or a raw
/// `\\.\PhysicalDriveN` / block node). Windows: the disk numbers when both have one, else the drive letters. Linux: the
/// whole disks under each (through device-mapper and md), else the device numbers. None when it cannot be told.
pub fn same_volume(dir: &Path, target: &Path) -> Option<bool> {
    #[cfg(test)]
    if let Some(v) = TEST_SAME_VOLUME.with(|c| c.get()) {
        return Some(v);
    }
    #[cfg(windows)]
    {
        let s = dir.to_string_lossy();
        let dir = PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s));
        let letter = |p: &Path| {
            let b = p.to_string_lossy().as_bytes().to_vec();
            (b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic()).then(|| b[0].to_ascii_uppercase())
        };
        match (crate::drive_thermal::win::disk_number(&dir), crate::drive_thermal::win::disk_number(target)) {
            (Some(a), Some(b)) => Some(a == b),
            _ => match (letter(&dir), letter(target)) {
                (Some(a), Some(b)) => Some(a == b),
                _ => None,
            },
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &Path| std::fs::metadata(p).ok().map(|m| crate::drive_temp::device_number(&m));
        let disks = |d: u64| crate::bench::profile_guard::linux_backing_disks(Path::new("/sys"), libc::major(d), libc::minor(d)).ok();
        let (a, b) = (dev(dir)?, dev(target)?);
        match (disks(a), disks(b)) {
            (Some(x), Some(y)) => Some(x.iter().any(|d| y.contains(d))),
            _ => Some(std::fs::metadata(dir).ok()?.dev() == b),
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (dir, target);
        None
    }
}

/// The recorders of one test row: one per attempt, so a retest's counted row carries its own series and the first
/// try keeps its own. `start` gets the attempt number (1, 2, ...); None when telemetry is off.
pub struct Attempts<'a> {
    start: Option<Box<dyn FnMut(u32) -> Recorder + 'a>>,
    attempt: u32,
    cur: Option<Recorder>,
}

impl<'a> Attempts<'a> {
    pub fn new(start: Option<Box<dyn FnMut(u32) -> Recorder + 'a>>) -> Self {
        Attempts { start, attempt: 0, cur: None }
    }
    /// Before an attempt's first pass: starts its sampler. A recorder an earlier attempt left running is finished
    /// first and returned, so its file is still named.
    pub fn begin(&mut self) -> Option<Telemetry> {
        let left = self.end();
        if let Some(start) = self.start.as_mut() {
            self.attempt += 1;
            self.cur = Some(start(self.attempt));
        }
        left
    }
    /// After an attempt's last pass (or when the row stops or fails): its telemetry.
    pub fn end(&mut self) -> Option<Telemetry> {
        self.cur.take().map(Recorder::finish)
    }
}

/// A sampler running beside a row: started before the attempt's first pass, finished after its last.
pub struct Recorder {
    stop: Arc<AtomicBool>,
    rx: Option<std::sync::mpsc::Receiver<Telemetry>>,
    early: Option<Telemetry>,
    limit: Duration,
    /// The series file's name, kept here too so a sampler that does not stop in time still has its file named.
    name: Option<String>,
}

fn unavailable(why: String) -> Telemetry {
    Telemetry { status: format!("unavailable: {why}"), ocp: OCP_NOT_READ.into(), wa_note: "no telemetry was read: write amplification is unknown".into(), ..Default::default() }
}

/// Starts the sampler over `src` on its own thread; `finish` waits at most `limit` for it.
pub fn start_with(src: Box<dyn LogSource>, args: SamplerArgs, limit: Duration) -> Recorder {
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("mapio-telemetry".into()).spawn(move || {
        let _ = tx.send(run_sampler(&*src, &s2, args));
    });
    match spawned {
        Ok(_) => Recorder { stop, rx: Some(rx), early: None, limit, name: None },
        Err(e) => Recorder { stop, rx: None, early: Some(unavailable(format!("the sampler thread could not start: {e}"))), limit, name: None },
    }
}

struct DurableSeries(std::io::BufWriter<std::fs::File>);
impl Write for DurableSeries {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> { self.0.write(buf) }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()?;
        self.0.get_ref().sync_all()
    }
}

/// Starts the sampler for the drive under `target`, writing to `dir/name`. A drive that cannot be resolved gets a
/// record that says why (no thread, no file).
pub fn start(target: &Path, expect_serial: Option<String>, dir: &Path, name: String, on_sample: Arc<dyn Fn(&Sample) + Send + Sync>) -> Recorder {
    let src = match log_source_for(target) {
        Ok(s) => s,
        Err(e) => return Recorder { stop: Arc::new(AtomicBool::new(true)), rx: None, early: Some(unavailable(e)), limit: FINISH_LIMIT, name: None },
    };
    // A file or folder target has no gated serial: the one read now is pinned and checked every second, as the
    // drive profile re-checks its serial before each log read.
    let expect_serial = expect_serial.or_else(|| src.serial());
    let path = dir.join(&name);
    let kept_name = name.clone();
    let open = Box::new(move || -> Result<SeriesOut, String> {
        let f = std::fs::OpenOptions::new().create_new(true).write(true).open(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        crate::history_io::sync_parent(&path).map_err(|e| e.to_string())?;
        Ok(SeriesOut { name, w: Box::new(DurableSeries(std::io::BufWriter::new(f))) })
    });
    let mut r = start_with(src, SamplerArgs { interval: SAMPLE_INTERVAL, expect_serial, open, on_sample }, FINISH_LIMIT);
    r.name = Some(kept_name);
    r
}

impl Drop for Recorder {
    /// A row that fails before it finishes still stops its sampler thread.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Recorder {
    /// Stops the sampler and returns the row's telemetry; waits at most the limit (a hung read keeps its thread).
    pub fn finish(mut self) -> Telemetry {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(rx) = self.rx.take() {
            let limit = self.limit;
            return rx.recv_timeout(limit).unwrap_or_else(|_| {
                let mut t = unavailable(format!("the sampler did not stop within {:.0} s (a drive read hung); its series file may still hold samples", limit.as_secs_f64()));
                t.file = self.name.take();
                t
            });
        }
        self.early.take().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_thermal_series_is_the_telemetry_inside_the_window_on_both_systems() {
        let s = |at_ms: u64, c: Option<f64>| Sample { at_ms, temp_c: c, ..Default::default() };
        let tel = Telemetry { preview: vec![s(900, Some(40.0)), s(1000, Some(41.0)), s(2000, None), s(3000, Some(43.5)), s(4100, Some(44.0))], ..Default::default() };
        let got = thermal_series(Some(&tel), Some(1000), Some(4000));
        assert_eq!(got.iter().map(|x| (x.t_ms, x.temp_c)).collect::<Vec<_>>(), vec![(0, 41.0), (2000, 43.5)], "inside the window, with a temperature");
        assert!(got.iter().all(|x| x.source == "nvme-log-02h"));
        assert!(thermal_series(None, Some(1000), Some(4000)).is_empty(), "no telemetry, no series");
        assert!(thermal_series(Some(&tel), None, Some(4000)).is_empty(), "no window, no series");
    }
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::Mutex;

    /// A health log (02h) with made-up values.
    fn e18_health_page() -> Vec<u8> {
        let hex = include_str!("../../tests/fixtures/telemetry/log02_e18.hex").trim();
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
    }

    fn supported_page(with_c0: bool) -> Vec<u8> {
        let mut d = vec![0u8; LEN_SUPPORTED];
        d[4 * LID_HEALTH as usize] = 1;
        if with_c0 {
            d[4 * LID_OCP_SMART as usize] = 1;
        }
        d
    }

    fn health_with_duw(duw: u128) -> Vec<u8> {
        let mut d = e18_health_page();
        d[48..64].copy_from_slice(&duw.to_le_bytes());
        d
    }

    fn ocp_with(phys: u128) -> Vec<u8> {
        let mut d = vec![0u8; LEN_OCP];
        d[0..16].copy_from_slice(&phys.to_le_bytes());
        d[494..496].copy_from_slice(&3u16.to_le_bytes());
        d[496..512].copy_from_slice(&OCP_SMART_GUID);
        d
    }

    #[test]
    fn health_page_with_made_up_values_parses() {
        let h = parse_health(&e18_health_page()).unwrap();
        assert_eq!(h.thermal.temp_k, Some(301), "bytes 2:1 are 0x012D");
        assert_eq!(h.thermal.critical_warning, Some(0));
        assert_eq!(h.data_units_read, 10_000_000);
        assert_eq!(h.data_units_written, 5_000_000);
        assert_eq!(h.host_read_cmds, 100_000_000);
        assert_eq!(h.host_write_cmds, 50_000_000);
        assert_eq!(h.media_errors, 0);
        assert_eq!((h.thermal.tmt1_count, h.thermal.tmt2_count), (Some(6), Some(1)));
    }

    #[test]
    fn health_page_gives_the_throttle_times_and_warning_minutes() {
        let mut d = e18_health_page();
        d[192..196].copy_from_slice(&7u32.to_le_bytes());
        d[196..200].copy_from_slice(&2u32.to_le_bytes());
        d[224..228].copy_from_slice(&90u32.to_le_bytes());
        d[228..232].copy_from_slice(&15u32.to_le_bytes());
        let t = parse_health(&d).unwrap().thermal;
        assert_eq!((t.wctt_min, t.cctt_min, t.tmt1_s, t.tmt2_s), (Some(7), Some(2), Some(90), Some(15)));
    }

    #[test]
    fn a_short_health_page_is_refused_not_guessed() {
        assert!(parse_health(&e18_health_page()[..511]).is_err());
        assert!(parse_health(&[]).is_err());
    }

    #[test]
    fn zero_kelvin_is_no_temperature_reading() {
        let mut d = e18_health_page();
        d[1] = 0;
        d[2] = 0;
        assert_eq!(parse_health(&d).unwrap().thermal.temp_k, None);
    }

    #[test]
    fn the_supported_log_says_c0_is_advertised_only_when_its_bit_is_set() {
        assert_eq!(lid_supported(&supported_page(true), LID_OCP_SMART), Ok(true));
        assert_eq!(lid_supported(&supported_page(false), LID_OCP_SMART), Ok(false));
        assert_eq!(lid_supported(&supported_page(false), LID_HEALTH), Ok(true));
        let mut bit_other = vec![0u8; LEN_SUPPORTED];
        bit_other[4 * 0xC0 + 1] = 1; // a bit of the entry's second byte is not LSUPP
        assert_eq!(lid_supported(&bit_other, LID_OCP_SMART), Ok(false));
        assert!(lid_supported(&vec![0u8; 0x300], LID_OCP_SMART).is_err(), "a page too short for the entry is an error");
    }

    #[test]
    fn ocp_physical_writes_are_bytes_15_to_0_and_the_guid_is_checked() {
        let mut d = ocp_with(0x0123_4567_89AB_CDEF_0011_2233_4455_6677);
        d[16] = 0xFF;
        let o = parse_ocp_smart(&d).unwrap();
        assert_eq!(o.physical_written, 0x0123_4567_89AB_CDEF_0011_2233_4455_6677, "bytes after 15 are not this counter");
        assert_eq!(o.physical_read, 0xFF);
        assert_eq!(o.version, 3);
        assert!(parse_ocp_smart(&d[..511]).is_err(), "short page");
        d[511] ^= 1;
        assert!(parse_ocp_smart(&d).unwrap_err().contains("GUID"), "a C0h page with another GUID is not the OCP log");
    }

    #[test]
    fn write_amplification_is_physical_bytes_over_host_bytes() {
        // 1000 host data units = 512,000,000 host bytes; 2,000,000,000 physical bytes: WA 3.90625.
        let wa = write_amplification(10, 2_000_000_010, 5, 1005).unwrap();
        assert!((wa - 3.90625).abs() < 1e-12);
    }

    #[test]
    fn write_amplification_is_unknown_never_zero_when_a_counter_stalls_or_goes_back() {
        assert!(write_amplification(5, 5, 0, 1000).unwrap_err().contains("did not move"), "physical counter stalled");
        assert!(write_amplification(5, 9, 7, 7).unwrap_err().contains("wrote nothing"));
        assert!(write_amplification(9, 5, 0, 10).unwrap_err().contains("backward"));
        assert!(write_amplification(5, 9, 10, 0).unwrap_err().contains("backward"));
        assert!(write_amplification(0, 1, 0, u128::MAX).is_err(), "a host count whose bytes do not fit is refused");
    }

    #[test]
    fn get_log_cdw10_packs_numd_rae_and_lid() {
        assert_eq!(get_log_cdw10(0x02, 512, false), (127 << 16) | 0x02, "the profile reader's existing word");
        assert_eq!(get_log_cdw10(0x02, 512, true), (127 << 16) | (1 << 15) | 0x02);
        assert_eq!(get_log_cdw10(0x00, 1024, true), (255 << 16) | (1 << 15));
        assert_eq!(get_log_cdw10(0xC0, 512, true), (127 << 16) | (1 << 15) | 0xC0);
    }

    #[test]
    fn a_counter_above_2_pow_53_is_saved_exactly_as_a_string() {
        let s = Sample { data_units_written: Some(u128::MAX), media_errors: Some(7), ..Default::default() };
        let v = serde_json::to_value(&s).expect("an all-FF counter must not fail the save");
        assert_eq!(v["data_units_written"], serde_json::Value::String(u128::MAX.to_string()));
        assert_eq!(v["media_errors"], serde_json::json!(7));
        let back: Sample = serde_json::from_value(v).unwrap();
        assert_eq!(back, s);
    }

    /// Fake drive: the host counter steps by 1000 data units per health read and the OCP counter by `phys_step` per C0h
    /// read. It raises `stop` after `stop_after` health reads so the sampler stops by itself.
    struct FakeDrive {
        with_c0: bool,
        supported_ok: bool,
        health_fail_from: u64,
        phys_step: u128,
        c0_guid_ok: bool,
        reads: AtomicU64,
        duw: Mutex<u128>,
        phys: Mutex<u128>,
        stop_after: u64,
        stop: Arc<AtomicBool>,
        serials: Mutex<Vec<&'static str>>,
    }

    impl LogSource for FakeDrive {
        fn log(&self, lid: u8, _len: usize) -> Result<Vec<u8>, String> {
            match lid {
                LID_SUPPORTED if self.supported_ok => Ok(supported_page(self.with_c0)),
                LID_SUPPORTED => Err("Get Log Page 00h failed".into()),
                LID_HEALTH => {
                    let n = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
                    if n >= self.stop_after {
                        self.stop.store(true, Ordering::SeqCst);
                    }
                    if n >= self.health_fail_from {
                        return Err("the health log did not answer".into());
                    }
                    let mut duw = self.duw.lock().unwrap();
                    *duw += 1000;
                    Ok(health_with_duw(*duw))
                }
                LID_OCP_SMART => {
                    let mut p = self.phys.lock().unwrap();
                    *p += self.phys_step;
                    let mut d = ocp_with(*p);
                    if !self.c0_guid_ok {
                        d[496] = 0;
                    }
                    if self.with_c0 { Ok(d) } else { Err("not supported".into()) }
                }
                _ => Err("unexpected log".into()),
            }
        }
        fn serial(&self) -> Option<String> {
            let mut s = self.serials.lock().unwrap();
            let v = if s.len() > 1 { s.remove(0) } else { s[0] };
            (!v.is_empty()).then(|| v.to_string()) // "" stands for a serial that could not be read
        }
    }

    fn fake(with_c0: bool, stop_after: u64) -> FakeDrive {
        FakeDrive {
            with_c0,
            supported_ok: true,
            health_fail_from: u64::MAX,
            phys_step: 2_000_000_000,
            c0_guid_ok: true,
            reads: AtomicU64::new(0),
            duw: Mutex::new(0),
            phys: Mutex::new(0),
            stop_after,
            stop: Arc::new(AtomicBool::new(false)),
            serials: Mutex::new(vec!["SN1"]),
        }
    }

    /// A writer that keeps the bytes in a shared buffer.
    #[derive(Clone, Default)]
    struct Mem(Arc<Mutex<Vec<u8>>>);
    impl Write for Mem {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Counts lines and keeps the last one only, so a long run is checked without holding its file in memory.
    #[derive(Clone, Default)]
    struct LineCount(Arc<Mutex<(u64, Vec<u8>)>>);
    impl Write for LineCount {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            let mut g = self.0.lock().unwrap();
            for &c in b {
                if c == b'\n' {
                    g.0 += 1;
                    g.1.clear();
                } else {
                    g.1.push(c);
                }
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn args_to(w: impl Write + Send + 'static, expect: Option<&str>) -> SamplerArgs {
        SamplerArgs { interval: Duration::ZERO, expect_serial: expect.map(str::to_string), open: Box::new(move || Ok(SeriesOut { name: "t.jsonl".into(), w: Box::new(w) })), on_sample: Arc::new(|_| {}) }
    }

    fn run(d: &FakeDrive) -> (Telemetry, Vec<Sample>) {
        let mem = Mem::default();
        let t = run_sampler(d, &d.stop.clone(), args_to(mem.clone(), None));
        let text = String::from_utf8(mem.0.lock().unwrap().clone()).unwrap();
        (t, text.lines().map(|l| serde_json::from_str(l).unwrap()).collect())
    }

    #[test]
    fn a_drive_without_c0_is_recorded_as_not_advertised_and_never_as_zero() {
        let (t, lines) = run(&fake(false, 3));
        assert_eq!(t.ocp, OCP_NOT_ADVERTISED);
        assert_eq!(t.samples, 4, "three reads, then the final sample after the stop");
        assert!(lines.iter().all(|s| s.physical_written.is_none() && s.wa_interval.is_none()));
        assert_eq!(t.wa_row, None);
        assert!(t.wa_note.contains("not advertise"), "the note says why WA is unknown: {}", t.wa_note);
        let json = serde_json::to_value(&t).unwrap();
        assert!(json["preview"][0].get("physical_written").is_none(), "an absent counter is absent, not 0");
    }

    #[test]
    fn a_drive_with_c0_gets_physical_writes_and_a_row_wa() {
        let (t, lines) = run(&fake(true, 4));
        assert_eq!(t.ocp, OCP_ADVERTISED);
        let phys: Vec<u128> = lines.iter().filter_map(|s| s.physical_written).collect();
        assert!(phys.len() == 5 && phys.windows(2).all(|w| w[1] > w[0]), "physical writes rise sample by sample");
        assert!(lines[0].wa_interval.is_none() && lines[1..].iter().all(|s| s.wa_interval.is_some()));
        // 2e9 physical bytes per step over 1000 units (512,000,000 bytes) per step = 3.90625.
        assert!((t.wa_row.unwrap() - 3.90625).abs() < 1e-9);
        assert_eq!(t.wa_note, "", "a computed WA carries no note");
    }

    #[test]
    fn a_stalled_physical_counter_gives_unknown_wa_not_zero() {
        let mut d = fake(true, 4);
        d.phys_step = 0;
        let (t, lines) = run(&d);
        assert_eq!(t.wa_row, None);
        assert!(t.wa_note.contains("did not move"), "{}", t.wa_note);
        assert!(lines.iter().all(|s| s.wa_interval.is_none()));
    }

    #[test]
    fn a_listed_c0_with_another_guid_is_not_ocp_format_and_is_not_read_again() {
        let mut d = fake(true, 3);
        d.c0_guid_ok = false;
        let (t, lines) = run(&d);
        assert_eq!(t.ocp, OCP_NOT_OCP_FORMAT);
        assert!(lines.iter().all(|s| s.physical_written.is_none() && s.read_error.is_none()));
        assert_eq!((t.wa_row, t.read_errors), (None, 0));
        assert!(t.wa_note.contains("not in the OCP format"), "{}", t.wa_note);
    }

    #[test]
    fn a_drive_whose_health_log_does_not_answer_is_unavailable_once_with_no_samples_and_no_file() {
        let mut d = fake(true, 5);
        d.health_fail_from = 1;
        let opened = Arc::new(AtomicBool::new(false));
        let o2 = opened.clone();
        let args = SamplerArgs {
            interval: Duration::ZERO,
            expect_serial: None,
            open: Box::new(move || {
                o2.store(true, Ordering::SeqCst);
                Ok(SeriesOut { name: "x".into(), w: Box::new(Mem::default()) })
            }),
            on_sample: Arc::new(|_| {}),
        };
        let t = run_sampler(&d, &AtomicBool::new(false), args);
        assert!(t.status.starts_with("unavailable:") && t.status.contains("did not answer"), "{}", t.status);
        assert_eq!((t.samples, t.read_errors), (0, 0));
        assert!(t.file.is_none() && !opened.load(Ordering::SeqCst), "no series file for a drive that never answered");
        assert_eq!(d.reads.load(Ordering::SeqCst), 1, "one read, not one per second");
    }

    #[test]
    fn a_health_read_that_fails_later_is_recorded_in_that_second_and_nothing_is_zeroed() {
        let mut d = fake(false, 3);
        d.health_fail_from = 2;
        let (t, lines) = run(&d);
        assert_eq!(t.status, "sampled");
        assert_eq!(t.read_errors, 3);
        assert!(lines[0].temp_c.is_some());
        assert_eq!(lines[1].temp_c, None);
        assert_eq!(lines[1].data_units_written, None);
        assert!(lines[1].read_error.as_deref().unwrap().contains("did not answer"));
    }

    #[test]
    fn an_unreadable_supported_log_still_tries_c0_once_and_uses_it_when_it_is_ocp() {
        let mut d = fake(true, 3);
        d.supported_ok = false;
        let (t, lines) = run(&d);
        assert_eq!(t.ocp, OCP_PRESENT_UNLISTED);
        assert!(lines.iter().all(|s| s.physical_written.is_some()));
        assert!(t.wa_row.is_some(), "{}", t.wa_note);
    }

    #[test]
    fn an_unreadable_supported_log_and_no_c0_answer_are_both_named_not_assumed_missing() {
        let mut d = fake(false, 2);
        d.supported_ok = false;
        let (t, lines) = run(&d);
        assert!(t.ocp.starts_with("unreadable: 00h: ") && t.ocp.contains("; C0h: not supported"), "{}", t.ocp);
        assert!(lines.iter().all(|s| s.physical_written.is_none() && s.read_error.is_none()), "C0h is not read every second");
        assert!(t.wa_note.contains("supported log pages"));
    }

    #[test]
    fn samples_follow_the_interval_and_one_more_is_taken_after_the_stop() {
        // A full machine can delay any sample, so none may come before its slot in any run, and the final sample must
        // come without a wait in one of the runs. A sampler that waits for it does so in every run.
        let mut last_gaps = Vec::new();
        for _ in 0..20 {
            let d = fake(false, 4);
            let mut a = args_to(Mem::default(), None);
            a.interval = Duration::from_millis(40);
            let t = run_sampler(&d, &d.stop.clone(), a);
            assert_eq!(t.samples, 5, "four reads raise the stop, then the final sample");
            let at: Vec<f64> = t.preview.iter().map(|s| s.t_s).collect();
            assert!((0..4).all(|k| at[k] >= 0.040 * k as f64 - 0.005), "a sample came before its slot: {at:?}");
            last_gaps.push(at[4] - at[3]);
            if at[4] - at[3] < 0.020 && at[4] < 0.155 { return; }
        }
        panic!("the final sample always waited: {last_gaps:?}");
    }

    #[test]
    fn retest_attempts_each_get_their_own_recorder_and_series() {
        let started = std::cell::RefCell::new(Vec::new());
        let mut att = Attempts::new(Some(Box::new(|n: u32| {
            started.borrow_mut().push(n);
            let mut a = args_to(Mem::default(), None);
            a.interval = Duration::from_millis(10);
            a.open = Box::new(move || Ok(SeriesOut { name: format!("try{n}"), w: Box::new(Mem::default()) }));
            start_with(Box::new(fake(false, u64::MAX)), a, FINISH_LIMIT)
        })));
        let att = std::cell::RefCell::new(&mut att);
        let mut rows: Vec<(String, Option<String>)> = Vec::new();
        let once = || {
            assert!(att.borrow_mut().begin().is_none());
            Ok(crate::bench::TestResult { name: "t".into(), ..Default::default() })
        };
        crate::bench::runner::try_with_retest(once, |_| true, || false, |r| rows.push((r.name.clone(), att.borrow_mut().end().and_then(|t| t.file)))).unwrap();
        assert_eq!(*started.borrow(), vec![1, 2]);
        assert_eq!(rows, vec![("t (first try)".into(), Some("try1".into())), ("t".into(), Some("try2".into()))], "the counted retest row has its own series");
        assert!(Attempts::new(None).begin().is_none(), "telemetry off: nothing starts");
    }

    #[test]
    fn a_raw_target_with_another_serial_is_not_sampled() {
        let d = fake(true, 3);
        let t = run_sampler(&d, &d.stop.clone(), args_to(Mem::default(), Some("OTHER")));
        assert!(t.status.contains("gated serial"), "{}", t.status);
        assert_eq!(d.reads.load(Ordering::SeqCst), 0, "no log read on a drive that is not the gated one");
    }

    #[test]
    fn a_serial_change_by_the_end_marks_the_series_and_drops_the_row_wa() {
        let d = fake(true, 3);
        // Start check, the checks before samples 2 and 3, then another drive by the final sample and the end check.
        *d.serials.lock().unwrap() = vec!["SN1", "SN1", "SN1", "SN2"];
        let t = run_sampler(&d, &d.stop.clone(), args_to(Mem::default(), Some("sn1")));
        assert_eq!(t.status, "sampled");
        assert!(t.drive_changed);
        let last = t.last.as_ref().unwrap();
        assert!(last.data_units_written.is_none() && last.read_error.as_deref().unwrap().contains("another serial"), "the other drive's counters are not read");
        assert_eq!(t.wa_row, None);
        assert!(t.wa_note.contains("another serial"));
    }

    #[test]
    fn an_unreadable_serial_skips_that_second_and_is_not_called_another_drive() {
        let d = fake(false, 3);
        *d.serials.lock().unwrap() = vec!["SN1", "SN1", "", "SN1"];
        let t = run_sampler(&d, &d.stop.clone(), args_to(Mem::default(), Some("SN1")));
        assert!(!t.drive_changed, "an unread serial is unknown, not another drive");
        assert_eq!(t.read_errors, 1);
        assert_eq!(t.preview.iter().filter(|s| s.read_error.as_deref().is_some_and(|e| e.contains("could not be read"))).count(), 1);
    }

    #[test]
    fn a_long_run_keeps_memory_bounded_and_writes_every_sample_to_the_file() {
        let n = 150_000u64;
        let d = fake(true, n);
        let lc = LineCount::default();
        let t = run_sampler(&d, &d.stop.clone(), args_to(lc.clone(), None));
        let g = lc.0.lock().unwrap();
        assert_eq!(t.samples, n + 1, "n reads, then the final sample after the stop");
        assert_eq!(g.0, n + 1, "every sample is a line of the series file");
        assert!(t.preview.len() <= PREVIEW_CAP && t.preview.len() > PREVIEW_CAP / 2, "preview {}", t.preview.len());
        assert!(t.preview_stride >= n / PREVIEW_CAP as u64, "stride {}", t.preview_stride);
        assert!(t.preview.windows(2).all(|w| w[1].t_s >= w[0].t_s), "the preview stays in time order");
        assert_eq!(g.1.len(), 0, "the file ends with a full line");
        assert_eq!(t.last.as_ref().unwrap().data_units_written, Some(1000 * (n as u128 + 1)));
        assert_eq!(t.first.as_ref().unwrap().data_units_written, Some(1000));
    }

    #[test]
    fn a_series_file_that_fails_mid_run_is_named_and_sampling_goes_on() {
        struct FailAfter(u32);
        impl Write for FailAfter {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                if self.0 == 0 {
                    return Err(std::io::Error::other("disk full"));
                }
                self.0 -= 1;
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let d = fake(false, 5);
        let t = run_sampler(&d, &d.stop.clone(), args_to(FailAfter(2), None));
        assert_eq!(t.samples, 6);
        assert!(t.file_error.as_deref().unwrap().contains("disk full"));
    }

    #[test]
    fn series_names_are_recognized_and_nothing_else_is() {
        let n = series_name(1_764_000_000_000, 3, 1);
        assert_eq!(n, "1764000000000-row03-try1.jsonl");
        assert!(is_series_name(&n));
        for bad in ["bench.json", "x-row03-try1.jsonl", "1-row03-try1.json", "1-row-try1.jsonl", "1-row03-try1-x.jsonl", "../1-row03-try1.jsonl"] {
            assert!(!is_series_name(bad), "{bad}");
        }
    }

    #[test]
    fn run_tags_are_unique_while_live() {
        let a = RunTag::new();
        let b = RunTag::new();
        assert_ne!(a.0, b.0, "two runs started in the same millisecond get different tags");
        assert!(tag_is_live(&series_name(b.0, 0, 1)));
        let bt = b.0;
        drop(b);
        assert!(!tag_is_live(&series_name(bt, 0, 1)));
    }

    #[test]
    fn the_cli_series_folder_sits_beside_the_out_file() {
        assert_eq!(dir_beside(Path::new("runs/r1.json")), Path::new("runs/r1-telemetry"));
        assert_eq!(dir_beside(Path::new("r1.json")), Path::new("r1-telemetry"));
    }

    #[test]
    fn the_telemetry_folder_is_refused_when_missing_or_on_the_drive_under_test() {
        assert!(check_dir(None, |_| Some(false)).unwrap_err().contains("--out"));
        let Some(base) = crate::bench::scratch_dir("telemetry_check_dir") else { return };
        let dir = base.join(format!("telemetry-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(check_dir(Some(&dir), |_| Some(false)).unwrap(), dir, "created when missing");
        assert!(dir.is_dir());
        assert!(check_dir(Some(&dir), |_| Some(true)).unwrap_err().contains("drive under test"));
        assert!(check_dir(Some(&dir), |_| None).unwrap_err().contains("cannot be told"));
        #[cfg(unix)]
        {
            let link = base.join(format!("telemetry-link-{}", std::process::id()));
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&dir, &link).unwrap();
            assert!(check_dir(Some(&link), |_| Some(false)).unwrap_err().contains("is a link"));
            let _ = std::fs::remove_file(&link);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_returns_within_its_limit_when_a_read_hangs() {
        struct Hang;
        impl LogSource for Hang {
            fn log(&self, _: u8, _: usize) -> Result<Vec<u8>, String> {
                std::thread::sleep(Duration::from_secs(3));
                Err("late".into())
            }
        }
        let rec = start_with(Box::new(Hang), args_to(Mem::default(), None), Duration::from_millis(200));
        let t0 = Instant::now();
        let t = rec.finish();
        assert!(t0.elapsed() < Duration::from_secs(2), "finish waited {:?}", t0.elapsed());
        assert!(t.status.contains("did not stop"), "{}", t.status);
    }

    #[test]
    fn the_recorder_returns_the_sampler_series_and_streams_live_samples() {
        let d = fake(false, 3);
        let seen = Arc::new(AtomicU64::new(0));
        let s2 = seen.clone();
        let mut a = args_to(Mem::default(), None);
        a.on_sample = Arc::new(move |_| {
            s2.fetch_add(1, Ordering::SeqCst);
        });
        let stop = d.stop.clone();
        let rec = start_with(Box::new(d), a, FINISH_LIMIT);
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let t = rec.finish();
        assert!(t.samples >= 3, "{}", t.samples);
        assert_eq!(seen.load(Ordering::SeqCst), t.samples, "every sample went to the live view");
        assert_eq!(t.file.as_deref(), Some("t.jsonl"));
    }

    /// A raw Linux target resolves through its block node's own device number (st_rdev), the whole
    /// disk 259:0 here, to its controller; a devtmpfs-like number (st_dev of a node) has no disk.
    #[cfg(unix)]
    #[test]
    fn a_linux_raw_target_resolves_to_its_controller_by_the_nodes_own_device_number() {
        use std::os::unix::fs::symlink;
        let Some(base) = crate::bench::scratch_dir("telemetry_linux_sys") else { return };
        let root = base.join(format!("telemetry-sys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let disk = root.join("devices/pci0000:00/0000:02:00.0/nvme/nvme1/nvme1n1");
        std::fs::create_dir_all(&disk).unwrap();
        std::fs::create_dir_all(root.join("dev/block")).unwrap();
        symlink(&disk, root.join("dev/block/259:0")).unwrap();
        let c = root.join("class/nvme/nvme1");
        std::fs::create_dir_all(&c).unwrap();
        std::fs::write(c.join("serial"), "FIXTURE-SERIAL-02\n").unwrap();
        assert_eq!(linux_controller(&root, libc::makedev(259, 0)).unwrap(), "nvme1");
        assert!(linux_controller(&root, libc::makedev(0, 5)).unwrap_err().contains("not a disk"), "devtmpfs's own number");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn live_log_reads_are_refused_in_tests() {
        assert!(log_source_for(Path::new(r"\\.\PhysicalDrive0")).is_err());
        assert!(log_source_for(Path::new("/dev/nvme0n1")).is_err());
    }

    #[test]
    fn ocp_c3h_latency_monitor_decodes_valid_guid_and_rejects_bad_pages() {
        let mut page = vec![0u8; LEN_OCP];
        page[0] = 0x01;
        page[4..8].copy_from_slice(&12u32.to_le_bytes());
        page[8..12].copy_from_slice(&34u32.to_le_bytes());
        page[436..440].copy_from_slice(&56u32.to_le_bytes());
        page[494..496].copy_from_slice(&1u16.to_le_bytes());
        page[496..512].copy_from_slice(&OCP_LATENCY_MONITOR_GUID);
        let parsed = parse_ocp_latency_monitor(&page).expect("valid C3h GUID");
        assert_eq!(parsed.feature_status, 1);
        assert_eq!(parsed.active_bucket_counter[0], 12);
        assert_eq!(parsed.active_bucket_counter[1], 34);
        assert_eq!(parsed.static_bucket_counter[0], 56);
        assert_eq!(parsed.log_page_version, 1);
        page[511] ^= 0xff;
        assert!(parse_ocp_latency_monitor(&page).is_none(), "wrong GUID must be rejected");
        assert!(parse_ocp_latency_monitor(&page[..256]).is_none(), "short payload must be rejected");
    }
}

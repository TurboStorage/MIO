//! Disk sample types shared by collectors and history storage.

use serde::Serialize;

pub use crate::disk_buckets::{LAT_BUCKETS, SIZE_BUCKETS};

#[derive(Serialize, Clone, Default, Debug)]
pub struct DiskSec {
    pub t: u64,
    pub r_iops: f64,
    pub w_iops: f64,
    pub r_bps: f64,
    pub w_bps: f64,
    pub qd_avg: f64,
    pub qd_peak: f64,
    pub r_p50: f64,
    pub r_p99: f64,
    pub w_p50: f64,
    pub w_p99: f64,
    pub r_avg: f64,
    pub w_avg: f64,
    pub size_avg: f64,
    pub seq_pct: f64,
    pub busy: f64,
}

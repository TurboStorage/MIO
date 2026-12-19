//! Latency and request-size buckets shared by every disk histogram: the Windows DiskIo trace (`disk.rs`) and the
//! Linux block trace (`blk_trace.rs`) fill the same arrays, so the Disks view draws both the same way.

/// Latency buckets: floor(log2(microseconds)), 0 to 24 (up to about 16 s).
pub const LAT_BUCKETS: usize = 25;
/// Request-size buckets: floor(log2(bytes / 512)), 0 to 15 (512 B up to 16 MiB and more).
pub const SIZE_BUCKETS: usize = 16;

/// Latency bucket of a time in microseconds; anything under 1 us is bucket 0.
pub fn lat_bucket(us: f64) -> usize {
    if us < 1.0 {
        return 0;
    }
    (us.log2().floor() as usize).min(LAT_BUCKETS - 1)
}
/// Size bucket of a request in bytes; anything under 1 KiB is bucket 0.
pub fn size_bucket(bytes: u64) -> usize {
    if bytes < 1024 {
        return 0;
    }
    ((bytes / 512) as f64).log2().floor().min((SIZE_BUCKETS - 1) as f64) as usize
}
/// Percentile (0..1) from a log2 microsecond histogram, interpolated inside the bucket.
pub fn percentile(h: &[u64], q: f64) -> f64 {
    let total: u64 = h.iter().sum();
    if total == 0 {
        return 0.0;
    }
    let want = (q * total as f64).max(1.0);
    let mut seen = 0f64;
    for (i, &c) in h.iter().enumerate() {
        if c == 0 {
            continue;
        }
        if seen + c as f64 >= want {
            let lo = (1u64 << i) as f64;
            let frac = (want - seen) / c as f64;
            return lo * (1.0 + frac); // linear within [2^i, 2^(i+1))
        }
        seen += c as f64;
    }
    (1u64 << (h.len() - 1)) as f64 * 2.0
}


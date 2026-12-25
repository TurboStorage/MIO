use super::*;

pub(super) fn lat_bucket(us: f64) -> usize {
    if us <= 1.0 {
        return 0;
    }
    ((us.log2() * PER_OCTAVE as f64) as usize).min(LAT_BUCKETS - 1)
}
pub(super) fn bucket_us(i: usize) -> f64 {
    2f64.powf((i as f64 + 0.5) / PER_OCTAVE as f64)
}
pub(super) fn pct(h: &[u64], q: f64) -> f64 {
    let total: u64 = h.iter().sum();
    if total == 0 {
        return 0.0;
    }
    let want = ((total as f64) * q).ceil().max(1.0) as u64;
    let mut c = 0;
    for (i, v) in h.iter().enumerate() {
        c += v;
        if c >= want {
            return bucket_us(i);
        }
    }
    bucket_us(h.len() - 1)
}

/// The coarse (saved, 8-per-octave) bucket of a latency: the fine bucket divided by the octave split.
pub(super) fn coarse_bucket(us: f64) -> usize {
    lat_bucket(us) / (PER_OCTAVE / SAVED_PER_OCTAVE)
}

/// Percentile of a coarse histogram (one bucket per 1/8 octave). Each bucket is reported at its middle, 2^((c+0.5)/8) µs.
pub(super) fn pct_coarse(h: &[u64], q: f64) -> f64 {
    let total: u64 = h.iter().sum();
    if total == 0 {
        return 0.0;
    }
    let want = ((total as f64) * q).ceil().max(1.0) as u64;
    let mut c = 0;
    for (i, v) in h.iter().enumerate() {
        c += v;
        if c >= want {
            return 2f64.powf((i as f64 + 0.5) / SAVED_PER_OCTAVE as f64);
        }
    }
    2f64.powf((h.len() as f64 - 0.5) / SAVED_PER_OCTAVE as f64)
}

/// Chan et al.'s pairwise merge of two Welford states (count, mean, sum of squared deviations).
pub(super) fn merge_welford(a: (u64, f64, f64), b: (u64, f64, f64)) -> (u64, f64, f64) {
    let ((na, ma, m2a), (nb, mb, m2b)) = (a, b);
    if nb == 0 {
        return a;
    }
    if na == 0 {
        return b;
    }
    let n = na + nb;
    let delta = mb - ma;
    let mean = ma + delta * nb as f64 / n as f64;
    let m2 = m2a + m2b + delta * delta * na as f64 * nb as f64 / n as f64;
    (n, mean, m2)
}

/// Pooled latency across the passes of one row (build list 16): every pass's full histogram is added up and the
/// percentiles read from the sum; the mean is the completion-weighted mean of the pass means and the stddev is the
/// sample stddev of all completions (within- plus between-pass squares). None when there is nothing to pool (fewer
/// than two passes, or a pass without its histogram).
pub(super) fn pool_passes(passes: &[TestResult]) -> Option<PooledLat> {
    if passes.len() < 2 || passes.iter().any(|p| p.hist64.is_empty()) {
        return None;
    }
    let mut merged = vec![0u64; LAT_BUCKETS];
    let (mut n_all, mut sum, mut m2_all) = (0u64, 0f64, 0f64);
    let counts: Vec<u64> = passes.iter().map(|p| p.ops_r + p.ops_w).collect();
    for (p, n) in passes.iter().zip(&counts) {
        for (i, c) in &p.hist64 {
            merged[*i as usize] += c;
        }
        sum += p.lat_avg_us * *n as f64;
        n_all += n;
        if let Some(s) = p.lat_stddev_us {
            m2_all += (*n as f64 - 1.0).max(0.0) * s * s;
        }
    }
    if n_all == 0 {
        return None;
    }
    let mean = sum / n_all as f64;
    let between: f64 = passes.iter().zip(&counts).map(|(p, n)| *n as f64 * (p.lat_avg_us - mean).powi(2)).sum();
    let stddev = (n_all >= 2).then(|| ((m2_all + between) / (n_all as f64 - 1.0)).sqrt());
    Some(PooledLat {
        passes: passes.len() as u32,
        ops: n_all,
        avg_us: mean,
        stddev_us: stddev,
        p50_us: pct(&merged, 0.50),
        p95_us: pct(&merged, 0.95),
        p99_us: pct(&merged, 0.99),
        p999_us: pct(&merged, 0.999),
        p9999_us: pct(&merged, 0.9999),
    })
}

/// Microseconds of the interval [a, b] (ns) that lie inside the window [w0, w1] (ns).
pub(super) fn overlap_us(a: u64, b: u64, w0: u64, w1: u64) -> f64 {
    let (lo, hi) = (a.max(w0), b.min(w1));
    if hi > lo {
        (hi - lo) as f64 / 1000.0
    } else {
        0.0
    }
}

/// Saved histogram (8 buckets per octave, the format the UI and older history use) from the engine's fine one.
pub(super) fn coarse_hist(fine: &[u64]) -> Vec<u64> {
    fine.chunks(PER_OCTAVE / SAVED_PER_OCTAVE).map(|c| c.iter().sum()).collect()
}

/// Percentiles a result carries and the IO count each needs to be valid: n >= 10 / (1 - q) (the UI's rule).
pub(super) const PCT_NEEDS: [(&str, u64); 10] = [
    ("p50", 20),
    ("p95", 200),
    ("p99", 1_000),
    ("p99.9", 10_000),
    ("p99.99", 100_000),
    ("p99.999", 1_000_000),
    ("p99.9999", 10_000_000),
    ("p99.99999", 100_000_000),
    ("p99.999999", 1_000_000_000),
    ("p99.9999999", 10_000_000_000),
];

pub(super) fn too_few_ios(ops: u64) -> Vec<String> {
    PCT_NEEDS.iter().filter(|(_, need)| ops < *need).map(|(n, _)| n.to_string()).collect()
}

/// The 100 ms throughput series (bytes per second) of a measured part `el_s` long, from its bins: whole bins only,
/// as before. Everything after them (the partial last bin and completions drained after the clock stopped) is
/// returned as tail bytes, with the partial bin's width in ms when the time did not end on a boundary, so
/// series x 0.1 s + tail = every measured byte. Returns (series, tail bytes, partial width).
#[cfg(test)]
pub(super) fn build_series(bins: &[u64], el_s: f64) -> (Vec<f64>, u64, Option<u64>) {
    build_series_at(bins, el_s, 1000 / BINS_PER_S)
}

/// `build_series` for points `point_ms` wide (100 ms, or coarser for a pass longer than about 2 h; see `timeline`).
pub(super) fn build_series_at(bins: &[u64], el_s: f64, point_ms: u64) -> (Vec<f64>, u64, Option<u64>) {
    let per_s = 1000.0 / point_ms.max(1) as f64;
    let raw = (el_s * per_s) as usize;
    let whole = raw.min(bins.len());
    // The partial width belongs to the bin after the last whole one; none when the bins ran out first.
    let rem_ms = if raw > bins.len() { 0 } else { ((el_s - whole as f64 / per_s) * 1000.0).round().min(point_ms.saturating_sub(1) as f64) as u64 };
    let tail: u64 = bins[whole..].iter().sum();
    let series = bins[..whole].iter().map(|b| *b as f64 * per_s).collect();
    (series, tail, (rem_ms >= 1).then_some(rem_ms))
}

/// Everything about one measured pass that `build_result` turns into a `TestResult`.
pub(super) struct PassInput<'a> {
    pub(super) spec: &'a TestSpec,
    /// Measured time, s.
    pub(super) el: f64,
    pub(super) workers: Vec<WorkerOut>,
    /// Bytes per kept point (`point_bins` 100 ms bins each: 1 up to about 2 h, then 10, 100, ...).
    pub(super) bins: Vec<u64>,
    /// Requests per kept point, the same points as `bins` (format 2: `series_ops`); empty when not given.
    pub(super) bin_ops: Vec<u64>,
    /// Requests that reached the live timeline after their part was drained: added to the tail (as `late_bytes`).
    pub(super) late_ops: u64,
    pub(super) point_bins: usize,
    /// Seconds per latency row in `sec_lat`/`sec_ns` (1 up to about 2 h), and the seconds they cover in all (0 = every
    /// row whole).
    pub(super) sec_span: u64,
    pub(super) sec_total: usize,
    /// Bytes that reached the live timeline after their part was drained (see `timeline::Bins`): added to the tail.
    pub(super) late_bytes: u64,
    pub(super) lat_stamp: &'static str,
    /// Whether the achieved queue depth may be judged (batch or sync stamping, not split-bytes).
    pub(super) judge_qd: bool,
    pub(super) affinity: Affinity,
    pub(super) affinity_start: u32,
    /// What the layout made of the pinning mode, when it is not what the name says (see `topology::class_note`).
    pub(super) affinity_note: Option<&'static str>,
    pub(super) pattern: &'a str,
    pub(super) sys_cpu: Vec<Option<f32>>,
    pub(super) steady: Option<bool>,
    pub(super) steady_at: f64,
    pub(super) start_wall: u64,
    pub(super) end_wall: u64,
    pub(super) split: bool,
    /// The kept per-second latency rows (`SEC_BUCKETS` coarse counts each, flattened, and each row's latency sum, ns);
    /// empty when not kept.
    pub(super) sec_lat: Vec<u64>,
    pub(super) sec_ns: Vec<u64>,
    /// Split rows: when the first worker finished, seconds after the measured start (None when no worker did).
    pub(super) first_done_s: Option<f64>,
}

/// Requested outstanding I/Os of a test: qd x threads (the engine's limits are the queue depth's NVMe maximum and the
/// thread count's field width, checked where the row is planned).
pub(super) fn total_oio(spec: &TestSpec) -> u64 {
    if let Some(n) = spec.shared_qd { return u64::from(n); }
    if let Some(streams) = &spec.streams {
        return streams.iter().fold(0u64, |n,s| n.saturating_add(u64::from(s.qd) * u64::from(s.threads)));
    }
    (spec.qd.max(1) as u64).saturating_mul(spec.threads.max(1) as u64)
}

/// Turns one measured pass into its result: merged histogram and percentiles, series, stall figure, achieved queue
/// depth, per-worker figures and validity flags. Pure (no I/O, no clock).
pub(super) fn build_result(p: PassInput) -> TestResult {
    let spec = p.spec;
    let el = p.el.max(0.001);
    let mut hist = vec![0u64; LAT_BUCKETS];
    let mut submit_hist = vec![0u64; LAT_BUCKETS];
    let (mut br, mut bw, mut or_, mut ow, mut mx, mut sum, mut busy, mut hold) = (0u64, 0u64, 0u64, 0u64, 0f64, 0f64, 0f64, 0f64);
    let (mut tm_ops, mut tm_us_sum, mut tm_us_max, mut tm_method, mut tm_read_hits) = (0u64, 0f64, 0f64, "", 0u64);
    let mut size_ops_tot: Vec<u64> = Vec::new();
    let (mut s_mx, mut s_sum, mut s_ops) = (0f64, 0f64, 0u64);
    let mut welford = (0u64, 0f64, 0f64);
    let (mut sl_sum, mut sl_mx, mut cl_sum, mut cl_mx, mut sp_ops) = (0f64, 0f64, 0f64, 0f64, 0u64);
    let mut traffic = Traffic::default();
    // Format 2: read/write split, slat/clat and TRIM distributions, merged over the workers.
    let (mut dir_r, mut dir_w) = (DirLat::new(), DirLat::new());
    let (mut slat_h, mut clat_h, mut trim_h) = (vec![0u64; SEC_BUCKETS], vec![0u64; SEC_BUCKETS], vec![0u64; SEC_BUCKETS]);
    let (mut max_w_secs, mut min_w_mbps) = (0f64, f64::MAX);
    let mut flags: Vec<String> = Vec::new();
    let mut workers = Vec::with_capacity(p.workers.len());
    let mut stall_totals = [[(0u64,0.0);5];2];
    let mut cpu_missing = false;
    let mut cpu_over = false;
    let mut worker_low = false;
    for w in &p.workers {
        let a = &w.acc;
        for (sum, &(n, us)) in stall_totals.iter_mut().flatten().zip(a.stalls.iter().flatten()) {
            sum.0 += n;
            sum.1 += us;
        }
        for (i, v) in a.hist.iter().enumerate() {
            hist[i] += v;
        }
        if a.submit_ops > 0 {
            for (i, v) in a.submit_hist.iter().enumerate() {
                submit_hist[i] += v;
            }
            s_mx = s_mx.max(a.submit_max_us);
            s_sum += a.submit_sum_us;
            s_ops += a.submit_ops;
        }
        sl_sum += a.slat_sum_us;
        sl_mx = sl_mx.max(a.slat_max_us);
        cl_sum += a.clat_sum_us;
        cl_mx = cl_mx.max(a.clat_max_us);
        sp_ops += a.split_ops;
        dir_r.merge(&a.dir_r);
        dir_w.merge(&a.dir_w);
        for (t, x) in [(&mut slat_h, &a.slat_hist), (&mut clat_h, &a.clat_hist), (&mut trim_h, &a.trim_hist)] {
            for (d, v) in t.iter_mut().zip(x.iter()) {
                *d += v;
            }
        }
        br += a.br;
        bw += a.bw;
        or_ += a.or_;
        ow += a.ow;
        mx = mx.max(a.max_us);
        sum += a.sum_us;
        busy += a.busy_us;
        hold += a.hold_us;
        welford = merge_welford(welford, (a.lat_n, a.lat_mean, a.lat_m2));
        tm_ops += a.trim_ops;
        tm_read_hits += a.trim_read_hits;
        if size_ops_tot.len() < a.size_ops.len() {
            size_ops_tot.resize(a.size_ops.len(), 0);
        }
        for (i, n) in a.size_ops.iter().enumerate() {
            size_ops_tot[i] += n;
        }
        tm_us_sum += a.trim_us_sum;
        tm_us_max = tm_us_max.max(a.trim_us_max);
        if !a.trim_method.is_empty() {
            tm_method = a.trim_method;
        }
        traffic.merge(w.traffic);
        if w.secs > 0.0 {
            max_w_secs = max_w_secs.max(w.secs);
            if a.bytes() > 0 {
                min_w_mbps = min_w_mbps.min(a.bytes() as f64 / w.secs);
            }
        }
        let mut info = w.info.clone();
        info.ops = a.ops();
        // Format 2: the worker's own bytes, speed over the measured window, and latency (sparse fine histogram).
        info.bytes_r = a.br;
        info.bytes_w = a.bw;
        info.mbps = (a.bytes() > 0).then(|| a.bytes() as f64 / el);
        info.lat = LatDetail::from_fine(&a.hist, a.sum_us, a.max_us, (a.lat_n, a.lat_mean, a.lat_m2), false, true);
        if p.judge_qd {
            let d = a.busy_us / 1e6 / el;
            info.qd_device = Some(d);
            info.qd_host_held = Some(a.hold_us / 1e6 / el);
            if d < 0.9 * info.qd.max(1) as f64 {
                worker_low = true;
            }
        }
        if !w.cpu_ok {
            cpu_missing = true;
        } else if info.cpu_pct.is_some_and(|c| c > 90.0) {
            cpu_over = true;
        }
        workers.push(info);
    }
    let total_ops = or_ + ow;
    // Kept points are `point_bins` bins wide; `g` of them make a second (or one point is `unit_s` seconds when coarser).
    let point_bins = p.point_bins.max(1);
    let point_ms = point_bins as u64 * (1000 / BINS_PER_S);
    let g = (BINS_PER_S as usize / point_bins).max(1);
    let unit_s = (point_bins / BINS_PER_S as usize).max(1);
    let (series, tail, last_ms) = build_series_at(&p.bins, el, point_ms);
    let tail = tail + p.late_bytes;
    let whole = series.len();
    // Format 2: requests per kept point, cut at the same whole points as `series`; the rest is the tail.
    let series_ops: Vec<u64> = p.bin_ops.iter().take(whole).copied().collect();
    let tail_ops = p.bin_ops.iter().skip(whole).sum::<u64>() + p.late_ops;
    let mixed = or_ > 0 && ow > 0;
    // Slowest whole second (leave out the first and last, which are partial); the slowest whole point when coarser.
    let avg = (br + bw) as f64 / el;
    let mut slowest = None;
    if whole >= 4 * g && avg > 0.0 {
        let secs_v: Vec<f64> = (1..(whole / g).saturating_sub(1)).map(|s| series[s * g..s * g + g].iter().sum::<f64>() / g as f64).collect();
        if let Some(m) = secs_v.iter().cloned().reduce(f64::min) {
            slowest = Some(m / avg * 100.0);
        }
    }
    let (slowest_worker_s, slowest_worker_mbps) = if p.split && max_w_secs > 0.0 { (Some(max_w_secs), if min_w_mbps < f64::MAX { Some(min_w_mbps) } else { None }) } else { (None, None) };
    let requested = total_oio(spec) as f64;
    let (qd_device, qd_host_held) = if p.judge_qd {
        let d = busy / 1e6 / el;
        if d < 0.9 * requested {
            flags.push(FLAG_HOST_LIMITED.into());
        }
        // A worker may intentionally yield credits to its peers under a shared cap.
        if worker_low && spec.shared_qd.is_none() {
            flags.push(FLAG_WORKER_HOST_LIMITED.into());
        }
        (Some(d), Some(hold / 1e6 / el))
    } else {
        flags.push(FLAG_QD_NOT_EVALUATED.into());
        (None, None)
    };
    if cpu_over {
        flags.push(FLAG_WORKER_CPU_OVER_90.into());
    }
    if cpu_missing {
        flags.push(FLAG_CPU_NOT_MEASURED.into());
    }
    if total_ops == 0 && tm_ops == 0 {
        flags.push(FLAG_NO_IO_COMPLETED.into());
    }
    let few = too_few_ios(or_ + ow);
    if !few.is_empty() {
        flags.push(FLAG_TOO_FEW_IOS.into());
    }
    // Build list 16: per-second percentiles from the shared per-second arrays (seconds with no completions are left out).
    // Rows past about 2 h cover `sec_span` seconds each (the last one what is left).
    let mut lat_per_s = Vec::new();
    let span = p.sec_span.max(1) as usize;
    for k in 0..p.sec_ns.len() {
        let Some(row) = p.sec_lat.get(k * SEC_BUCKETS..(k + 1) * SEC_BUCKETS) else { break };
        let n: u64 = row.iter().sum();
        if n == 0 {
            continue;
        }
        let start = k * span;
        let width = if p.sec_total > 0 { span.min(p.sec_total.saturating_sub(start)).max(1) } else { span };
        lat_per_s.push(LatSecond { s: start as u32, span_s: (width != 1).then_some(width as u32), ops: n, mean_us: p.sec_ns[k] as f64 / 1000.0 / n as f64, p50_us: pct_coarse(row, 0.50), p99_us: pct_coarse(row, 0.99), p999_us: pct_coarse(row, 0.999) });
    }
    // Build list 18: the first worker's finish, and the bytes the bins hold up to it (every worker still busy).
    let (first_done_s, first_done_mbps) = match (p.split, p.first_done_s) {
        (true, Some(f)) if f > 0.0 => {
            // The whole bins before f, plus the part of the bin f falls in (pro rata), so the bytes cover exactly f.
            let at = f * 1000.0 / point_ms as f64;
            let k = (at.floor() as usize).min(p.bins.len());
            let whole: u64 = p.bins[..k].iter().sum();
            let part = p.bins.get(at.floor() as usize).map_or(0.0, |b| *b as f64 * (at - at.floor()).clamp(0.0, 1.0));
            (Some(f), Some((whole as f64 + part) / f))
        }
        _ => (None, None),
    };
    let phases = Some(crate::phases::classify(&series, point_ms));
    // 5.9: changepoints on whole seconds of the undecimated bins (the measured part only). Past about 2 h a unit is one
    // kept point of `unit_s` seconds: the rules run on those units (their windows are then `unit_s` times as long), and
    // the result is put back in seconds and bytes.
    let secs_bins = &p.bins[..whole.min(p.bins.len())];
    let per_unit = super::changepoint::per_second(secs_bins, g);
    let per_s: Vec<f64> = per_unit.iter().map(|v| v / unit_s as f64).collect();
    let in_secs = |mut c: super::changepoint::Changepoint| {
        c.at_s *= unit_s as u32;
        c.bytes_before *= unit_s as u64;
        c
    };
    let cache_drop = super::changepoint::first_sustained_drop(&per_s).map(in_secs);
    let changepoints = super::changepoint::level_shifts(&per_s).into_iter().map(in_secs).collect();
    TestResult {
        external_passes: Vec::new(),
        v3: Default::default(),
        verify: None,
        passthrough_issue: None,
        busy_s: None,
        busy_bps: None,
        avg_access_us: None,
        replay: None,
        test_spec: Some(spec.clone()),
        name: spec.name.clone(),
        sweep: None,
        error_budget: None,
        errors_tolerated: 0,
        failed_requests: Vec::new(),
        error_log_file: None,
        headline_policy: HeadlinePolicy::Peak,
        bs: spec.bs,
        qd: spec.qd,
        threads: spec.threads.max(1),
        seq: spec.seq,
        read_pct: spec.read_pct,
        pre: spec.pre,
        passes: 1,
        pass_mbps: vec![avg],
        secs: el,
        bytes_r: br,
        bytes_w: bw,
        traffic_r: traffic.read,
        traffic_w: traffic.written,
        ops_r: or_,
        ops_w: ow,
        mbps: avg,
        iops: total_ops as f64 / el,
        lat_avg_us: if total_ops > 0 { sum / total_ops as f64 } else { 0.0 },
        p50_us: pct(&hist, 0.50),
        p95_us: pct(&hist, 0.95),
        p99_us: pct(&hist, 0.99),
        p999_us: pct(&hist, 0.999),
        p9999_us: pct(&hist, 0.9999),
        p99999_us: pct(&hist, 0.99999),
        p999999_us: pct(&hist, 0.999999),
        p9999999_us: pct(&hist, 0.9999999),
        p99999999_us: pct(&hist, 0.99999999),
        p999999999_us: pct(&hist, 0.999999999),
        max_us: mx,
        slowest_pct: slowest,
        retested: false,
        steady: p.steady,
        steady_at_s: p.steady_at,
        delay_s: spec.delay_s,
        flush: spec.flush,
        trim: None,
        burst: spec.burst.filter(|n| *n > 0),
        burst_run: None,
        burst_run_state: None,
        burst_row_state: None,
        burst_delay_us: spec.burst_delay_us.filter(|d| *d > 0),
        size_mix: spec.size_mix.as_ref().map(|v| v.iter().enumerate().map(|(i, l)| SizeMixRecord { bs: l.bs, pct: l.pct, ops: size_ops_tot.get(i).copied().unwrap_or(0) }).collect()),
        trim_mix: spec.trim_mix_pct.filter(|p| *p > 0).map(|pct| TrimMixRecord {
            share_pct: pct,
            ops: tm_ops,
            avg_us: if tm_ops > 0 { tm_us_sum / tm_ops as f64 } else { 0.0 },
            max_us: tm_us_max,
            method: tm_method.to_string(),
            reads_of_trimmed: tm_read_hits,
            hist: if tm_ops > 0 { trim_h.clone() } else { Vec::new() },
            map_unit: super::trim_map::needs_map(spec).then(|| super::trim_map::map_unit(spec)),
            earlier_rows_trimmed: false,
        }),
        rate_iops: spec.rate_iops,
        rate_mbps: spec.rate_mbps,
        arrival: (super::worker::Arrival::parse(spec.arrival.as_deref()) == super::worker::Arrival::Poisson).then(|| "poisson".to_string()),
        pressure: (spec.rate_iops.is_some() || spec.rate_mbps.is_some()).then(|| {
            let mbps_iops = spec.rate_mbps.map(|m| m * 1e6 / spec.bs.max(1) as f64);
            let offered = match (spec.rate_iops, mbps_iops) {
                (Some(iops), Some(mbps)) => (iops as f64).min(mbps),
                (Some(iops), None) => iops as f64,
                (None, Some(mbps)) => mbps,
                (None, None) => 0.0,
            };
            let offered_iops = offered.floor().max(0.0) as u64;
            let scheduled: u64 = p.workers.iter().map(|w| w.acc.arrivals_scheduled).sum();
            let attempted: u64 = p.workers.iter().map(|w| w.acc.arrivals_attempted).sum();
            let issued: u64 = p.workers.iter().map(|w| w.acc.arrivals_issued).sum();
            let late: u64 = p.workers.iter().map(|w| w.acc.arrivals_late).sum();
            let failures: u64 = p.workers.iter().map(|w| w.acc.pressure_failures).sum();
            let arrival_completions: u64 = p.workers.iter().map(|w| w.acc.arrivals_completed).sum();
            let mut arrival_hist = vec![0; LAT_BUCKETS];
            let mut arrival_sum_us = 0.0;
            let mut arrival_max_us: f64 = 0.0;
            for w in &p.workers {
                for (total, count) in arrival_hist.iter_mut().zip(&w.acc.arrival_latency_hist) { *total += count; }
                arrival_sum_us += w.acc.arrival_latency_sum_us;
                arrival_max_us = arrival_max_us.max(w.acc.arrival_latency_max_us);
            }
            let completions = or_ + ow;
            PressureMetrics {
                offered_iops,
                arrivals_scheduled: scheduled,
                arrivals_attempted: attempted,
                arrivals_issued: issued,
                arrival_completions,
                arrival_latency: LatDetail::of_hist(&arrival_hist, arrival_sum_us, arrival_max_us),
                completions,
                failures,
                late,
                unserved: scheduled.saturating_sub(attempted),
                achieved_iops: completions as f64 / el,
                latency_basis: "intended_time".into(),
            }
        }),
        refill_pct: spec.refill_pct.filter(|p| *p > 0),
        warm_source: super::worker::row_warms(spec, p.pattern).into(),
        think_us: spec.think_us.filter(|&t| t > 0),
        qd1_probe: None,
        slowest_worker_s,
        slowest_worker_mbps,
        hist: coarse_hist(&hist),
        series,
        phases,
        temp_c_start: None,
        temp_c_end: None,
        thermal_start: None,
        thermal_end: None,
        telemetry: None,
        start_ms: Some(p.start_wall),
        end_ms: Some(p.end_wall),
        pass_slowest_pct: vec![slowest],
        warmup_mbps: None,
        pass_detail: Vec::new(),
        total_oio: total_oio(spec),
        lat_stamp: p.lat_stamp.into(),
        affinity: Some(p.affinity.name().to_string()),
        affinity_start: (p.affinity != Affinity::None).then_some(p.affinity_start),
        affinity_note: p.affinity_note.map(str::to_string),
        buffer_placement: None,
        pattern: (p.pattern != "random").then(|| p.pattern.to_string()),
        qd_device,
        qd_host_held,
        workers,
        worker_brief: Vec::new(),
        sys_cpu_pct: p.sys_cpu,
        median_mbps: None,
        min_mbps: None,
        max_mbps: None,
        pass_cv: None,
        median_ci_low: None,
        median_ci_high: None,
        median_ci_confidence: None,
        too_few_ios: few,
        flags,
        series_tail_bytes: (tail > 0).then_some(tail),
        series_last_ms: last_ms,
        series_ms: (point_ms != 1000 / BINS_PER_S).then_some(point_ms),
        series_file: None,
        series_not_saved: None,
        series_file_dir: None,
        steady_rounds: None,
        steady_whole_mbps: None,
        steady_range_pct: None,
        steady_slope_pct: None,
        pts_steady: None,
        seq_end: None,
        steady_state: None,
        steady_window_s: None,
        strict_steady: p.steady,
        steady_stop_reason: None,
        steady_rule: None,
        cache_drop,
        changepoints,
        engine: None,
        submit_lat_avg_us: (s_ops > 0).then(|| s_sum / s_ops as f64),
        submit_p50_us: (s_ops > 0).then(|| pct(&submit_hist, 0.50)),
        submit_p95_us: (s_ops > 0).then(|| pct(&submit_hist, 0.95)),
        submit_p99_us: (s_ops > 0).then(|| pct(&submit_hist, 0.99)),
        submit_p999_us: (s_ops > 0).then(|| pct(&submit_hist, 0.999)),
        submit_max_us: (s_ops > 0).then_some(s_mx),
        submit_hist: if s_ops > 0 { coarse_hist(&submit_hist) } else { Vec::new() },
        slat_avg_us: (sp_ops > 0).then(|| sl_sum / sp_ops as f64),
        slat_max_us: (sp_ops > 0).then_some(sl_mx),
        clat_avg_us: (sp_ops > 0).then(|| cl_sum / sp_ops as f64),
        clat_max_us: (sp_ops > 0).then_some(cl_mx),
        latency_source: LAT_SOURCE_FASTEST_PASS.into(),
        lat_stddev_us: (welford.0 >= 2).then(|| (welford.2 / (welford.0 - 1) as f64).sqrt()),
        hist64: hist.iter().enumerate().filter(|(_, v)| **v > 0).map(|(i, v)| (i as u32, *v)).collect(),
        lat_per_s,
        pooled_lat: None,
        first_done_s,
        first_done_mbps,
        steady_metric: None,
        steady_judged_rounds: None,
        stream_results: None,
        stall_totals: (hist.iter().sum::<u64>() > 0).then_some(stall_totals),
        cipher_ns: spec.cipher.map(|_| p.workers.iter().map(|w| w.acc.cipher_ns).sum()),
        hist_r: if mixed { coarse_hist(&dir_r.hist) } else { Vec::new() },
        hist_w: if mixed { coarse_hist(&dir_w.hist) } else { Vec::new() },
        lat_r: if mixed { LatDetail::from_fine(&dir_r.hist, dir_r.sum_us, dir_r.max_us, dir_r.welford, false, true) } else { None },
        lat_w: if mixed { LatDetail::from_fine(&dir_w.hist, dir_w.sum_us, dir_w.max_us, dir_w.welford, false, true) } else { None },
        slat: LatDetail::from_coarse(&slat_h, sp_ops, sl_sum, sl_mx),
        clat: LatDetail::from_coarse(&clat_h, sp_ops, cl_sum, cl_mx),
        series_ops: if p.bin_ops.is_empty() { Vec::new() } else { series_ops },
        series_tail_ops: (!p.bin_ops.is_empty() && tail_ops > 0).then_some(tail_ops),
        series_file_bins: None,
        series_file_secs: None,
    }
}

/// a steady-state row reports its steady window, not the whole-run mean (which includes the fast
/// transient on SLC-cache drives). Saves the per-round means; with five or more rounds the headline `mbps` (and `iops`,
/// scaled by the same ratio) becomes the mean of the last five rounds, with the window's range, slope and PTS verdict.
/// Latency and percentiles stay whole-run (the histogram is not kept per round); `latency_source` says so.
/// Aggregates per-stream results for multi-stream rows (`TestSpec::streams`, 5e).
pub(super) fn build_stream_results(streams: &[super::spec::StreamSpec], stream_indices: &[usize], workers: &[WorkerOut], el: f64) -> Vec<super::result::StreamResult> {
    let el = el.max(0.001);
    streams.iter().enumerate().map(|(s_idx, st)| {
        let mut hist = vec![0u64; LAT_BUCKETS];
        let mut or_ = 0u64;
        let mut ow = 0u64;
        let mut br = 0u64;
        let mut bw = 0u64;
        let mut sum_us = 0.0f64;
        let mut max_us = 0.0f64;
        let mut welford = (0u64, 0.0f64, 0.0f64);
        for (w, &idx) in workers.iter().zip(stream_indices.iter()) {
            if idx != s_idx { continue; }
            or_ += w.acc.or_;
            ow += w.acc.ow;
            br += w.acc.br;
            bw += w.acc.bw;
            sum_us += w.acc.sum_us;
            if w.acc.max_us > max_us { max_us = w.acc.max_us; }
            for (d, s) in hist.iter_mut().zip(&w.acc.hist) { *d += s; }
            let n2 = w.acc.lat_n;
            if n2 > 0 {
                let n1 = welford.0;
                let tot = n1 + n2;
                let delta = w.acc.lat_mean - welford.1;
                welford.1 += delta * (n2 as f64 / tot as f64);
                welford.2 += w.acc.lat_m2 + delta * delta * (n1 as f64 * n2 as f64 / tot as f64);
                welford.0 = tot;
            }
        }
        let ops = or_ + ow;
        let bytes = br + bw;
        super::result::StreamResult {
            name: st.name.clone(),
            ops_r: or_,
            ops_w: ow,
            bytes_r: br,
            bytes_w: bw,
            mbps: (bytes as f64 / 1e6) / el,
            iops: ops as f64 / el,
            lat: (ops > 0).then(|| LatDetail::from_fine(&hist, sum_us, max_us, welford, false, true)).flatten(),
        }
    }).collect()
}

/// 5.9: `steady_state` is "reached" only when the reported window meets PTS; `steady_window_s` gives its bounds in
/// seconds (`round_s` per round).
/// One steady-state round's value of the judged metric (build list 17), from the shared bins: `start` and `per` are in
/// 100 ms bins. "mbps" bytes per second, "iops" requests per second, "lat_mean" the mean latency (µs) and "lat_p99" the
/// 99th percentile (µs, at the 8-per-octave grid) of the completions in the round. A round with no completions is 0.
pub(super) fn round_value(bins: &Bins, metric: &str, start: usize, per: usize) -> f64 {
    let end = start + per;
    // A rate over the round: the bins' sum scaled to one second (the runner's own formula for the MB/s rounds).
    let rate = |sum: u64| sum as f64 * BINS_PER_S as f64 / per as f64;
    match metric {
        "iops" => rate((start..end).map(|i| bins.ops_at(i)).sum()),
        "lat_mean" | "lat_p99" => {
            let (s0, s1) = (start / BINS_PER_S as usize, end / BINS_PER_S as usize);
            let mut hist = vec![0u64; SEC_BUCKETS];
            let mut ns = 0u64;
            for s in s0..s1 {
                ns += bins.sec_into(s, &mut hist);
            }
            let n: u64 = hist.iter().sum();
            if n == 0 {
                0.0
            } else if metric == "lat_mean" {
                ns as f64 / 1000.0 / n as f64
            } else {
                pct_coarse(&hist, 0.99)
            }
        }
        _ => rate((start..end).map(|i| bins.bytes_at(i)).sum()),
    }
}

/// Build list 17: `rounds` are the MB/s of each round (the headline); `judged` is the series the verdict reads, named by
/// `metric` ("mbps", "iops", "lat_mean" or "lat_p99"; see `spec::STEADY_METRICS`). The headline stays the last five
/// MB/s rounds' mean, and the range, slope, PTS verdict and `steady_state` come from the judged series, so the result
/// names the metric that settled.
pub(super) fn apply_steady_window(r: &mut TestResult, rounds: &[f64], round_s: u64, judged: &[f64], metric: &str) {
    if rounds.is_empty() {
        return;
    }
    r.steady_rounds = Some(rounds.to_vec());
    r.steady_metric = Some(metric.to_string());
    r.steady_judged_rounds = Some(judged.to_vec());
    r.latency_source = LAT_SOURCE_STEADY.into();
    r.steady_state = Some("not_reached".into());
    let Some(w_mb) = crate::stats::window_stats(rounds, 5) else { return };
    let judged_w = if judged.len() == rounds.len() { crate::stats::window_stats(judged, 5) } else { None };
    let end = (rounds.len() as u64 * round_s) as f64;
    r.steady_window_s = Some([end - (5 * round_s) as f64, end]);
    let verdict = judged_w.unwrap_or(w_mb);
    if verdict.pts_steady {
        r.steady_state = Some("reached".into());
    }
    let whole = r.mbps;
    if whole > 0.0 {
        r.iops *= w_mb.mean / whole;
    }
    r.steady_whole_mbps = Some(whole);
    r.mbps = w_mb.mean;
    r.steady_range_pct = Some(verdict.range_pct);
    r.steady_slope_pct = Some(verdict.slope_pct);
    r.pts_steady = Some(verdict.pts_steady);
}

/// Do the five latest rounds agree? Range within 2% of their mean and a trend under 1%.
/// One rule with the window statistics (`crate::stats::window_stats`, `tool_settled`).
pub(super) fn settled(rounds: &[f64]) -> bool {
    crate::stats::window_stats(rounds, 5).is_some_and(|w| w.tool_settled)
}

/// Results correctness: the timing contract (docs/TIMING-CONTRACT.md), the declared latency source, the
/// steady-state window across decay, wobble, drift and never-settled rounds, and old-record loading. No benchmark
/// runs on a drive: synthetic stamps, and one paced pass over a small regular file in the test temp folder.
#[cfg(test)]
mod p3_contract {
    use super::*;

    const MS: u64 = 1_000_000;

    /// One request on the synthetic clock (ns after `base`). `due` = intended start when paced.
    struct Req {
        due: Option<u64>,
        start: u64,
        done: u64,
        read: bool,
    }

    /// The accounting every loop applies to a completion: it counts only when `counts_in_window` accepts its stamp;
    /// the primary latency is intended-time when paced, the submit-time view is kept beside it; busy time is the
    /// overlap with the window. Built from the same pure pieces the loops call.
    fn replay(reqs: &[Req], measure_ns: u64, stop_ns: u64, bs: u64) -> (WorkerAcc, Bins, u64) {
        let bins = Bins::new();
        let mut acc = WorkerAcc::new();
        let mut drained = 0u64;
        for r in reqs {
            if !counts_in_window(true, r.done, stop_ns) || r.done < measure_ns {
                drained += bs;
                continue;
            }
            let bin = ((r.done - measure_ns) / BIN_NS) as usize;
            let submit_us = (r.done - r.start) as f64 / 1000.0;
            let lat_us = r.due.map_or(submit_us, |d| (r.done - d) as f64 / 1000.0);
            acc.record(bin, lat_us, r.due.map(|_| submit_us), overlap_us(r.start, r.done, measure_ns, stop_ns), r.read, bs, &bins);
        }
        acc.flush(&bins);
        (acc, bins, drained)
    }

    fn pass_of(acc: WorkerAcc, bins: &Bins, el_s: f64, spec: &TestSpec) -> TestResult {
        let w = WorkerOut { acc, secs: el_s, traffic: Traffic::default(), info: WorkerInfo { qd: spec.qd, ..Default::default() }, cpu_ok: true, leaked: false };
        let b: Vec<u64> = bins.bytes_vec();
        build_result(PassInput { spec, el: el_s, workers: vec![w], bins: b, lat_stamp: "batch", judge_qd: true, affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: false, sec_lat: vec![], sec_ns: vec![], point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops: vec![], late_ops: 0, first_done_s: None })
    }

    fn spec1(qd: u32) -> TestSpec {
        TestSpec { name: "p3".into(), bs: 4096, qd, threads: 1, read_pct: 100, ..Default::default() }
    }

    #[test]
    fn a_stall_shows_in_intended_latency_not_in_submit_latency_and_nothing_after_stop_counts() {
        // QD1 paced at one request per 10 ms; the window is 100 ms .. 600 ms. The request due at 300 ms stalls for
        // 55 ms; the requests due behind it start late (the loop was blocked) and complete 1 ms after they start.
        let mut reqs = Vec::new();
        let mut t_free = 0u64;
        for i in 1..=80u64 {
            let due = i * 10 * MS;
            let start = due.max(t_free);
            let dur = if i == 30 { 55 * MS } else { MS };
            reqs.push(Req { due: Some(due), start, done: start + dur, read: true });
            t_free = start + dur;
        }
        let (measure, stop) = (100 * MS, 600 * MS);
        let (acc, bins, drained) = replay(&reqs, measure, stop, 4096);
        // Counted by hand, not by the predicate under test: request i (1..=80) is due at 10 i ms and normally completes 1 ms
        // later; the stall of request 30 (done 355 ms) delays 31..=36 to 356..=361 ms and 37 is on time again. Requests
        // 10..=59 complete inside 100..=600 ms (50), 1..=9 complete before the window opens (9), 60..=80 after the stop (21).
        let want = 50u64;
        assert_eq!(acc.ops(), want);
        assert_eq!(drained, (9 + 21) * 4096, "9 requests before the window and 21 after the stop are outside it");
        assert_eq!(reqs.len() as u64, want + 9 + 21);
        assert_eq!(acc.bytes(), want * 4096);
        // The boundary itself: a completion stamped exactly at the stop instant counts, one nanosecond later does not.
        assert!(counts_in_window(true, stop, stop) && !counts_in_window(true, stop + 1, stop) && !counts_in_window(false, 0, stop));
        let binned: u64 = bins.bytes_vec().iter().sum();
        assert_eq!(binned, acc.bytes(), "bins and totals agree: nothing after the stop is in a bin");
        let r = pass_of(acc, &bins, 0.5, &spec1(1));
        let (sub_max, int_max) = (r.submit_max_us.unwrap(), r.max_us);
        assert!((sub_max - 55_000.0).abs() < 1.0, "submit max {sub_max}");
        assert!(int_max >= sub_max, "intended latency is never below submit latency");
        assert!(r.lat_avg_us > r.submit_lat_avg_us.unwrap(), "{} vs {:?}: intended-time is the primary, higher figure", r.lat_avg_us, r.submit_lat_avg_us);
        assert!(r.submit_p99_us.is_some() && r.submit_hist.iter().sum::<u64>() == want, "the labeled second view is complete");
    }

    #[test]
    fn unpaced_requests_have_one_latency_view_and_no_second() {
        let reqs: Vec<Req> = (0..50u64).map(|i| Req { due: None, start: 100 * MS + i * 4 * MS, done: 100 * MS + i * 4 * MS + 2 * MS, read: false }).collect();
        let (acc, bins, _) = replay(&reqs, 100 * MS, 400 * MS, 4096);
        let r = pass_of(acc, &bins, 0.3, &spec1(1));
        assert!(r.submit_lat_avg_us.is_none() && r.submit_hist.is_empty(), "no pacing: intended = submit, so no second view");
        assert!((r.lat_avg_us - 2000.0).abs() < 1e-6);
    }

    #[test]
    fn a_short_run_keeps_every_measured_byte() {
        // 40 ms of measurement: no whole 100 ms bin, so the series is empty and the bytes are the tail.
        let reqs: Vec<Req> = (0..10u64).map(|i| Req { due: None, start: i * 4 * MS, done: i * 4 * MS + MS, read: true }).collect();
        let (acc, bins, _) = replay(&reqs, 0, 40 * MS, 4096);
        let bytes = acc.bytes();
        let r = pass_of(acc, &bins, 0.04, &spec1(1));
        assert!(r.series.is_empty());
        assert_eq!(r.series_tail_bytes, Some(bytes), "series x 0.1 s + tail = measured bytes, also for a run under one bin");
        assert!(r.too_few_ios.contains(&"p99".to_string()) && r.flags.contains(&FLAG_TOO_FEW_IOS.to_string()), "10 IOs cannot back p99");
    }

    #[test]
    fn the_latency_source_is_declared_and_old_records_still_load() {
        let (acc, bins, _) = replay(&[Req { due: None, start: 0, done: MS, read: true }], 0, 100 * MS, 4096);
        let mut r = pass_of(acc, &bins, 0.1, &spec1(1));
        assert_eq!(r.latency_source, "fastest_pass", "latency, percentiles and histogram come from the fastest measured pass");
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["latency_source"], "fastest_pass");
        apply_steady_window(&mut r, &[1.0, 1.0, 1.0, 1.0, 1.0], 1, &[1.0, 1.0, 1.0, 1.0, 1.0], "mbps");
        assert_eq!(r.latency_source, "fastest_pass_whole_run", "a steady row's latency covers the whole measurement, its speed the last five rounds");
        // A record saved before the field existed loads with it empty and saves without it.
        let old = serde_json::json!({"name":"old","bs":4096,"qd":1,"threads":1,"seq":false,"read_pct":100,"pre":false,"passes":1,"pass_mbps":[1.0e6],"secs":1.0,"bytes_r":4096,"bytes_w":0,"ops_r":1,"ops_w":0,"mbps":1.0e6,"iops":1.0,"lat_avg_us":1.0,"p50_us":1.0,"p95_us":1.0,"p99_us":1.0,"p999_us":1.0,"p9999_us":1.0,"p99999_us":1.0,"p999999_us":1.0,"max_us":1.0,"slowest_pct":null,"retested":false,"steady":null,"steady_at_s":0.0,"hist":[],"series":[]});
        let loaded: TestResult = serde_json::from_value(old).unwrap();
        assert_eq!(loaded.latency_source, "");
        assert!(serde_json::to_value(&loaded).unwrap().get("latency_source").is_none());
        let run: BenchRun = serde_json::from_value(serde_json::json!({"id":3,"label":"old run","drive":"C:","when":1,"size_mb":64,"secs":5,"results":[serde_json::to_value(&loaded).unwrap()]})).unwrap();
        let again: BenchRun = serde_json::from_str(&serde_json::to_string(&run).unwrap()).unwrap();
        assert_eq!(run, again, "an old run survives a save and load unchanged");
        assert_eq!(run.headline_policy, HeadlinePolicy::Peak, "no policy saved means the old fastest-pass headline");
    }

    #[test]
    fn deep_tails_read_the_synthetic_histogram_at_7_8_and_9_nines() {
        // 10^10 completions: all at 10 us except k at 1000 us. The slow value is the q-th percentile exactly when the
        // tail 10^10 (1 - q) fits in k: 1000, 100 and 10 samples for 7, 8 and 9 nines.
        let (fast, slow) = (lat_bucket(10.0), lat_bucket(1000.0));
        let hist = |k: u64| {
            let mut h = vec![0u64; LAT_BUCKETS];
            h[fast] = 10_000_000_000 - k;
            h[slow] = k;
            h
        };
        for (q, tail) in [(0.9999999, 1000u64), (0.99999999, 100), (0.999999999, 10)] {
            assert_eq!(pct(&hist(tail + 1), q), bucket_us(slow), "q {q}: {} samples in the tail", tail + 1);
            assert_eq!(pct(&hist(tail - 1), q), bucket_us(fast), "q {q}: {} samples in the tail", tail - 1);
        }
    }

    #[test]
    fn deep_tail_fields_default_to_zero_on_old_records() {
        // A record saved before 7-9 nines existed loads with them at zero (not a made-up value) and saves them.
        let old = serde_json::json!({"name":"old","bs":4096,"qd":1,"threads":1,"seq":false,"read_pct":100,"pre":false,"passes":1,"pass_mbps":[1.0e6],"secs":1.0,"bytes_r":4096,"bytes_w":0,"ops_r":1,"ops_w":0,"mbps":1.0e6,"iops":1.0,"lat_avg_us":1.0,"p50_us":1.0,"p95_us":1.0,"p99_us":1.0,"p999_us":1.0,"p9999_us":1.0,"p99999_us":1.0,"p999999_us":1.0,"max_us":1.0,"slowest_pct":null,"retested":false,"steady":null,"steady_at_s":0.0,"hist":[],"series":[]});
        let loaded: TestResult = serde_json::from_value(old).unwrap();
        assert_eq!((loaded.p9999999_us, loaded.p99999999_us, loaded.p999999999_us), (0.0, 0.0, 0.0));
        let v = serde_json::to_value(&loaded).unwrap();
        assert_eq!(v["p999999999_us"], 0.0);
        let back: TestResult = serde_json::from_value(v).unwrap();
        assert_eq!(back, loaded);
    }

    #[test]
    fn steady_windows_for_decay_wobble_drift_and_never_settled() {
        let m = 1e6;
        let mk = |rounds: &[f64]| {
            let mut r = TestResult { mbps: 500.0 * m, iops: 5.0, steady: Some(false), ..Default::default() };
            let v: Vec<f64> = rounds.iter().map(|x| x * m).collect();
            apply_steady_window(&mut r, &v, 1, &v, "mbps");
            (r, v)
        };
        // Decay then flat: window = the flat tail.
        let (r, v) = mk(&[900.0, 600.0, 400.0, 300.0, 250.0, 250.0, 250.0, 250.0, 250.0]);
        assert_eq!((r.mbps, r.pts_steady), (250.0 * m, Some(true)));
        assert!(settled(&v));
        // Oscillation inside +-8%: PTS-steady (range 16% <= 20%), not the app's 2% gate.
        let (r, v) = mk(&[100.0, 108.0, 92.0, 108.0, 92.0]);
        assert_eq!(r.pts_steady, Some(true));
        assert!(!settled(&v));
        // Oscillation of +-12%: range 24% > 20%, not steady.
        assert_eq!(mk(&[100.0, 112.0, 88.0, 112.0, 88.0]).0.pts_steady, Some(false));
        // Drift: range 16% passes, slope across the window 16% > 10% fails.
        let (r, _) = mk(&[92.0, 96.0, 100.0, 104.0, 108.0]);
        assert_eq!(r.pts_steady, Some(false));
        assert!(r.steady_slope_pct.unwrap() > 10.0 && r.steady_range_pct.unwrap() <= 20.0);
        // Never settled (fewer than five rounds): headline untouched, no verdict, rounds saved.
        let (r, _) = mk(&[400.0, 300.0, 250.0, 240.0]);
        assert_eq!((r.mbps, r.pts_steady, r.steady, r.steady_rounds.as_ref().map(Vec::len)), (500.0 * m, None, Some(false), Some(4)));
        // Only the last five rounds count, however many came before.
        let (r, _) = mk(&[1000.0, 10.0, 100.0, 100.0, 100.0, 100.0, 100.0]);
        assert_eq!(r.mbps, 100.0 * m);
    }

    /// 5.9: the steady state is reported as a window (which rounds, in seconds) with "reached" or "not_reached".
    #[test]
    fn steady_state_is_a_window_or_not_reached() {
        let m = 1e6;
        let mk = |rounds: &[f64], round_s: u64| {
            let mut r = TestResult { mbps: 500.0 * m, ..Default::default() };
            { let v = rounds.iter().map(|x| x * m).collect::<Vec<_>>(); apply_steady_window(&mut r, &v, round_s, &v, "mbps"); }
            r
        };
        let r = mk(&[900.0, 600.0, 250.0, 250.0, 250.0, 250.0, 250.0], 60);
        assert_eq!((r.steady_state.as_deref(), r.steady_window_s), (Some("reached"), Some([120.0, 420.0])), "rounds 3..7 of 60 s");
        // Drift: five rounds exist, the window fails PTS: the headline is still the window (PTS reports it), labeled.
        let r = mk(&[92.0, 96.0, 100.0, 104.0, 108.0], 10);
        assert_eq!((r.steady_state.as_deref(), r.steady_window_s, r.mbps), (Some("not_reached"), Some([0.0, 50.0]), 100.0 * m));
        // Never settled: under five rounds, no window, headline is the whole run.
        let r = mk(&[400.0, 300.0], 10);
        assert_eq!((r.steady_state.as_deref(), r.steady_window_s, r.mbps), (Some("not_reached"), None, 500.0 * m));
        // Not a steady row: nothing set.
        assert_eq!(mk(&[], 10).steady_state, None);
        // Old records load without the new fields.
        let old: TestResult = serde_json::from_value(serde_json::json!({"name":"o","bs":4096,"qd":1,"threads":1,"seq":false,"read_pct":100,"pre":false,"passes":1,"pass_mbps":[1.0],"secs":1.0,"bytes_r":0,"bytes_w":0,"ops_r":0,"ops_w":0,"mbps":1.0,"iops":1.0,"lat_avg_us":1.0,"p50_us":1.0,"p95_us":1.0,"p99_us":1.0,"p999_us":1.0,"p9999_us":1.0,"p99999_us":1.0,"p999999_us":1.0,"max_us":1.0,"slowest_pct":null,"retested":false,"steady":null,"steady_at_s":0.0,"hist":[],"series":[]})).unwrap();
        assert!(old.steady_state.is_none() && old.cache_drop.is_none() && old.changepoints.is_empty());
        let old_pass: PassDetail = serde_json::from_value(serde_json::json!({"warmup":false})).unwrap();
        assert!(old_pass.p999_us.is_none(), "old pass without tail data stays unavailable, not a false zero");
        assert!(serde_json::to_value(old_pass).unwrap().get("p999_us").is_none(), "absent legacy percentile stays absent on save");
    }

    /// 5.9: every pass result carries the G2 cache drop and the level shifts of its per-second series, computed from the
    /// undecimated 100 ms bins.
    #[test]
    fn a_pass_carries_its_cache_drop_and_level_shifts() {
        let spec = TestSpec { name: "cp".into(), bs: 1 << 20, qd: 8, threads: 1, read_pct: 0, seq: true, ..Default::default() };
        // 60 s at 3000 B/s then 60 s at 1000 B/s, as 100 ms bins (300 and 100 bytes each).
        let bins: Vec<u64> = (0..1200).map(|i| if i < 600 { 300 } else { 100 }).collect();
        let w = WorkerOut { acc: WorkerAcc::new(), secs: 120.0, traffic: Traffic::default(), info: WorkerInfo { qd: 8, ..Default::default() }, cpu_ok: true, leaked: false };
        let r = build_result(PassInput { spec: &spec, el: 120.0, workers: vec![w], bins, lat_stamp: "batch", judge_qd: false, affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: false, sec_lat: vec![], sec_ns: vec![], point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops: vec![], late_ops: 0, first_done_s: None });
        let c = r.cache_drop.clone().expect("a 67% drop for 60 s is a G2 drop");
        assert_eq!((c.at_s, c.bytes_before, c.before_bps, c.after_bps), (60, 180_000, 3000.0, 1000.0));
        assert_eq!(r.changepoints.iter().map(|c| c.at_s).collect::<Vec<_>>(), vec![60]);
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["cache_drop"]["at_s"], 60);
        // A flat pass saves neither key.
        let w = WorkerOut { acc: WorkerAcc::new(), secs: 30.0, traffic: Traffic::default(), info: WorkerInfo { qd: 8, ..Default::default() }, cpu_ok: true, leaked: false };
        let flat = build_result(PassInput { spec: &spec, el: 30.0, workers: vec![w], bins: vec![200; 300], lat_stamp: "batch", judge_qd: false, affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: false, sec_lat: vec![], sec_ns: vec![], point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops: vec![], late_ops: 0, first_done_s: None });
        let v = serde_json::to_value(&flat).unwrap();
        assert!(v.get("cache_drop").is_none() && v.get("changepoints").is_none());
        // every pass keeps its own drop and level changes, so a drop in a pass that is not the fastest
        // survives in `pass_detail`.
        let d = PassDetail::of(&r, false);
        assert_eq!((d.cache_drop.as_ref().map(|c| c.at_s), d.changepoints.len()), (Some(60), 1));
        let v = serde_json::to_value(PassDetail::of(&flat, false)).unwrap();
        assert!(v.get("cache_drop").is_none() && v.get("changepoints").is_none(), "a flat pass saves neither key");
    }

    /// The real loops (completion-port batch loop, DiskSpd-style lookaside loop, blocking loop) on a 16 MiB regular
    /// file in the test temp folder, paced at 200 IOPS for one second: each counts about 200 requests in its window
    /// (not the completions drained after the stop), keeps intended-time latency as the primary figure and the
    /// submit-time latency as the second view. Not a drive benchmark.
    #[test]
    fn every_loop_counts_the_window_only_and_labels_both_latencies() {
        let Some(dir) = crate::bench::scratch_dir("p3-contract") else { return };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("mapio-bench.tmp");
        let mut folder = TestFolder { dir: dir.clone(), file: file.clone(), guard: Some(sys::DirGuard::open(&dir).unwrap()) };
        let size = 16u64 << 20;
        let stop = Arc::new(AtomicBool::new(false));
        let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
        let base = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
        let id = prepare(&file, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
        let base = Opts { flush_timeout_s: None, ident: Some(id), ..base };
        let paced = |qd: u32| TestSpec { name: format!("paced Q{qd}"), bs: 4096, qd, threads: 1, read_pct: 100, secs: Some(1), rate_iops: Some(200), ..Default::default() };
        let cases = vec![
            (paced(2), base.clone(), "batch loop"),
            (paced(2), Opts { flush_timeout_s: None, tuning: Tuning { loop_mode: LoopMode::Lookaside, ..Tuning::default() }, ..base.clone() }, "lookaside loop"),
            (paced(1), Opts { flush_timeout_s: None, sync_q1: true, ..base.clone() }, "sync loop"),
        ];
        for (sp, o, what) in &cases {
            let r = run_test(&file, size, 1, sp, o, seed(), &stop, &traffic, None, |_, _, _| {}).unwrap_or_else(|e| panic!("{what}: {e}"));
            let ops = r.ops_r + r.ops_w;
            // The bounds follow the pass's own measured length, not a guessed one: a loop paced at 200 IOPS cannot count more
            // than 200 x secs plus the requests in flight at the stop (qd) and one more at the boundary; a loop that also
            // counted its drain, or counted past the stop, would break the cap. Pacing is against intended times, so a
            // short scheduling hiccup is caught up; the floor (85%) fails only for a loop that lost a sixth of the window.
            let per_s = 200.0 * r.secs;
            assert!((0.5..=1.6).contains(&r.secs), "{what}: measured {} s for a 1 s window", r.secs);
            assert!(ops as f64 <= per_s + sp.qd as f64 + 1.0, "{what}: {ops} requests exceed the {per_s:.0} the pacing allows (+ qd {} + 1)", sp.qd);
            assert!(ops as f64 >= 0.85 * per_s, "{what}: {ops} requests, fewer than 85% of {per_s:.0}");
            assert_eq!(r.bytes_r + r.bytes_w, ops * 4096, "{what}: bytes and requests agree");
            assert!(r.traffic_r >= r.bytes_r, "{what}: drained completions are traffic, not window bytes");
            let sub = r.submit_lat_avg_us.unwrap_or_else(|| panic!("{what}: a paced run records the submit-time view"));
            assert!(r.lat_avg_us + 1e-6 >= sub, "{what}: intended-time latency {} is the primary and never below submit-time {sub}", r.lat_avg_us);
            let pressure = r.pressure.as_ref().unwrap_or_else(|| panic!("{what}: paced runs retain per-pass pressure counts"));
            assert_eq!(pressure.completions, ops, "{what}: pressure completions use the same measured window");
            assert!(pressure.arrivals_attempted >= pressure.arrivals_issued, "{what}: accepted requests are a subset of attempts");
            assert!(pressure.arrivals_issued >= pressure.arrival_completions, "{what}: cohort completions require accepted requests from that cohort");
            assert!(pressure.failures <= pressure.arrivals_attempted, "{what}: failures are a subset of attempts");
            assert_eq!(pressure.unserved, pressure.arrivals_scheduled.saturating_sub(pressure.arrivals_attempted), "{what}: unserved due arrivals include every missed scheduled event");
            assert!(pressure.late <= pressure.arrivals_attempted, "{what}: late arrivals are a subset of attempts");
            assert_eq!(pressure.arrival_latency.as_ref().map(|lat| lat.ops), Some(pressure.arrival_completions), "{what}: budget latency uses the scheduled-arrival cohort");
            assert_eq!(pressure.latency_budget_fraction(pressure.arrival_completions), Some(pressure.arrival_completions.min(pressure.arrivals_scheduled) as f64 / pressure.arrivals_scheduled as f64), "{what}: budget compliance uses scheduled arrivals as denominator");
            assert_eq!(pressure.latency_basis, "intended_time", "{what}: stable paced latency basis");
            let pass = PassDetail::of(&r, false);
            assert_eq!(pass.pressure, r.pressure, "{what}: pass detail preserves its own pressure sample");
            assert_eq!(pass.p999_us, pass.lat.as_ref().map(|lat| lat.p999_us), "{what}: pass tail percentile is presence-aware and belongs to that pass");
            assert_eq!(r.submit_hist.iter().sum::<u64>(), ops, "{what}: the second view covers every counted request");
            let rebuilt = r.series.iter().sum::<f64>() * 0.1 + r.series_tail_bytes.unwrap_or(0) as f64;
            assert!((rebuilt - (r.bytes_r + r.bytes_w) as f64).abs() < 1.0, "{what}: series + tail = window bytes");
            assert_eq!(r.latency_source, "fastest_pass", "{what}");
        }
        let missed = PressureMetrics {
            offered_iops: 10,
            arrivals_scheduled: 10,
            arrivals_attempted: 8,
            arrivals_issued: 8,
            arrival_completions: 8,
            arrival_latency: None,
            completions: 8,
            failures: 0,
            late: 0,
            unserved: 2,
            achieved_iops: 8.0,
            latency_basis: "intended_time".into(),
        };
        assert_eq!(missed.latency_budget_fraction(8), Some(0.8), "two unserved scheduled arrivals remain in the budget denominator");
        assert_eq!(missed.latency_budget_fraction(9), Some(0.8), "compliant completions cannot exceed the completed due-cohort count");
        folder.cleanup();
        assert!(!dir.exists(), "nothing left behind");
    }

    /// Contract claim "intended >= submit for every request" for a paced write that flushes after each request, in the
    /// batch and the lookaside loop (both views end at the flush return; every write gets its
    /// own flush, so a later write in a batch queues behind the earlier flushes, and the window check and bin use the
    /// flush-return time). Real loops on a 16 MiB regular file under `scratch_dir` (G: by default, see `bench/mod.rs`);
    #[test]
    fn paced_flushed_writes_keep_intended_at_or_above_submit() {
        let Some(dir) = crate::bench::scratch_dir("p3-flush") else { return };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("mapio-bench.tmp");
        let mut folder = TestFolder { dir: dir.clone(), file: file.clone(), guard: Some(sys::DirGuard::open(&dir).unwrap()) };
        let size = 16u64 << 20;
        let stop = Arc::new(AtomicBool::new(false));
        let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
        let base = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
        let id = prepare(&file, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
        let base = Opts { flush_timeout_s: None, ident: Some(id), ..base };
        let flushed = TestSpec { name: "paced flushed write".into(), bs: 4096, qd: 2, threads: 1, read_pct: 0, secs: Some(1), rate_iops: Some(200), flush: true, ..Default::default() };
        let unflushed = TestSpec { name: "paced write".into(), flush: false, ..flushed.clone() };
        let mixed = TestSpec { name: "paced flushed mixed".into(), read_pct: 50, ..flushed.clone() };
        let cases = vec![
            (base.clone(), "batch loop"),
            (Opts { flush_timeout_s: None, tuning: Tuning { loop_mode: LoopMode::Lookaside, ..Tuning::default() }, ..base.clone() }, "lookaside loop"),
        ];
        for (o, what) in &cases {
            let run = |sp: &TestSpec| run_test(&file, size, 1, sp, o, seed(), &stop, &traffic, None, |_, _, _| {}).unwrap_or_else(|e| panic!("{what}: {e}"));
            let plain = run(&unflushed);
            let r = run(&flushed);
            let sub = r.submit_lat_avg_us.unwrap_or_else(|| panic!("{what}: a paced run records the submit-time view"));
            assert!(r.lat_avg_us + 1e-6 >= sub, "{what}: intended {} us is below submit {sub} us: the flush is missing from the primary latency", r.lat_avg_us);
            // Verify the flush actually ran on every paced write (wall-clock r.lat_avg_us > plain.lat_avg_us is noisy on
            // O_DIRECT NVMe at 200 IOPS where 5 ms idle gaps already drain the write cache).
            let plain_flushes: u64 = plain.workers.iter().map(|x| x.flushes).sum();
            let flushes: u64 = r.workers.iter().map(|x| x.flushes).sum();
            assert_eq!(plain_flushes, 0, "{what}: unflushed paced writes unexpectedly issued {plain_flushes} flushes");
            assert!(flushes >= r.ops_w, "{what}: {flushes} flushes for {} counted writes: the flush is missing", r.ops_w);
            let ops = r.ops_r + r.ops_w;
            let per_s = 200.0 * r.secs;
            assert!(ops as f64 <= per_s + flushed.qd as f64 + 1.0, "{what}: {ops} requests exceed what the pacing allows");
            assert!(ops as f64 >= 0.85 * per_s, "{what}: {ops} requests, fewer than 85% of {per_s:.0}");
            assert_eq!(r.bytes_r + r.bytes_w, ops * 4096, "{what}: bytes and requests agree");
            // Mixed reads and flushed writes: reads completed before the stop are counted, not dropped for a flush time.
            let m = run(&mixed);
            let mops = m.ops_r + m.ops_w;
            assert!(m.ops_r > 0 && m.ops_w > 0, "{what}: mixed run counted reads {} and writes {}", m.ops_r, m.ops_w);
            let ratio = m.ops_r as f64 / m.ops_w as f64;
            assert!((0.5..=2.0).contains(&ratio), "{what}: a 50/50 mix counted reads:writes = {} : {} (a read dropped for a neighbor's flush would skew it)", m.ops_r, m.ops_w);
            assert!(mops as f64 >= 0.85 * 200.0 * m.secs, "{what}: mixed run {mops} requests, below 85% of the pace");
        }
        folder.cleanup();
    }

    /// "Flush after every write": an unpaced QD8 flushed-write run issues one flush per write (counted per worker), in
    /// the batch and the lookaside loop; the writes counted in the window never exceed the flushes.
    #[test]
    fn flushed_writes_get_one_flush_each() {
        let Some(dir) = crate::bench::scratch_dir("p3-flushcount") else { return };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("mapio-bench.tmp");
        let mut folder = TestFolder { dir: dir.clone(), file: file.clone(), guard: Some(sys::DirGuard::open(&dir).unwrap()) };
        let size = 16u64 << 20;
        let stop = Arc::new(AtomicBool::new(false));
        let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
        let base = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
        let id = prepare(&file, size, &base, 42, &stop, &traffic, &|_| {}).unwrap();
        let base = Opts { flush_timeout_s: None, ident: Some(id), ..base };
        let sp = TestSpec { name: "flushed QD8".into(), bs: 4096, qd: 8, threads: 1, read_pct: 0, secs: Some(1), flush: true, ..Default::default() };
        let cases = vec![
            (base.clone(), "batch loop"),
            (Opts { flush_timeout_s: None, tuning: Tuning { loop_mode: LoopMode::Lookaside, ..Tuning::default() }, ..base.clone() }, "lookaside loop"),
        ];
        for (o, what) in &cases {
            let r = run_test(&file, size, 1, &sp, o, seed(), &stop, &traffic, None, |_, _, _| {}).unwrap_or_else(|e| panic!("{what}: {e}"));
            let flushes: u64 = r.workers.iter().map(|x| x.flushes).sum();
            assert!(r.ops_w > 0, "{what}: no writes counted");
            assert!(flushes >= r.ops_w, "{what}: {flushes} flushes for {} counted writes: a write went unflushed", r.ops_w);
            // The pass's fastest-pass record and its warm-up/drain writes can add a few flushes beyond the counted ones.
            assert!(flushes <= r.ops_w + 2 * sp.qd as u64 + 2, "{what}: {flushes} flushes for {} counted writes: more than one flush per write", r.ops_w);
        }
        folder.cleanup();
    }

    /// A rate cap of 0 is refused, never read as 1 IOPS or as unpaced.
    #[test]
    fn a_zero_rate_is_refused() {
        assert!(super::super::spec::zero_rate(&TestSpec { rate_iops: Some(0), ..Default::default() }).is_some());
        assert!(super::super::spec::zero_rate(&TestSpec { rate_mbps: Some(0.0), ..Default::default() }).is_some());
        assert!(super::super::spec::zero_rate(&TestSpec { rate_iops: Some(5), rate_mbps: Some(1.5), ..Default::default() }).is_none());
        assert!(super::super::spec::zero_rate(&TestSpec::default()).is_none());
    }

    /// `clock = batch` backdates a resubmitted request's start to its batch stamp, which is before the pace due time of
    /// a paced or think-time request: intended would fall below submit. Such a row is refused, not run.
    #[test]
    fn batch_clock_is_refused_with_pacing_or_think_time() {
        let batch = Tuning { clock: Clock::Batch, ..Tuning::default() };
        let plain = TestSpec::default();
        assert!(super::super::spec::clock_batch_conflict(&batch, &plain).is_none(), "an unpaced row may use clock=batch");
        assert!(super::super::spec::clock_batch_conflict(&batch, &TestSpec { think_us: Some(0), ..Default::default() }).is_none(), "think time 0 is no think time");
        for sp in [TestSpec { rate_iops: Some(100), ..Default::default() }, TestSpec { rate_mbps: Some(5.0), ..Default::default() }, TestSpec { think_us: Some(50), ..Default::default() }] {
            assert!(super::super::spec::clock_batch_conflict(&batch, &sp).is_some(), "paced or think-time row must be refused with clock=batch");
            assert!(super::super::spec::clock_batch_conflict(&Tuning::default(), &sp).is_none(), "the default clock keeps intended >= submit");
        }
    }

    /// The blocking QD1 path (`sync_q1`) never reads the completion loop or the batch clock. A row that asks for either
    /// on that path would run with no effect, so it is refused, not run.
    #[test]
    fn sync_path_refuses_the_loop_and_clock_it_ignores() {
        let lookaside = Tuning { loop_mode: LoopMode::Lookaside, ..Tuning::default() };
        let batch = Tuning { clock: Clock::Batch, ..Tuning::default() };
        for t in [lookaside, batch] {
            assert!(super::super::spec::sync_path_conflict(&t, true).is_some(), "a sync row must refuse {t:?}");
            assert!(super::super::spec::sync_path_conflict(&t, false).is_none(), "a non-sync row keeps {t:?}");
        }
        assert!(super::super::spec::sync_path_conflict(&Tuning::default(), true).is_none(), "the default tuning runs on the sync path");
    }
}

/// Full latency statistics (build list 16-18): stddev, the 64-per-octave histogram, per-second percentiles, pooled
/// passes, the steady-state metric knob and the first-done figure. Synthetic completions only; no I/O.
#[cfg(test)]
mod eb_stats {
    use super::*;
    use crate::bench::spec::{check_steady_metric, Stats};

    const MS: u64 = 1_000_000;

    fn spec1() -> TestSpec {
        TestSpec { name: "eb".into(), bs: 4096, qd: 1, threads: 1, read_pct: 100, ..Default::default() }
    }

    /// One measured completion at `done_ns` (ns after the run base) with latency `lat_us`.
    fn put(acc: &mut WorkerAcc, bins: &Bins, done_ns: u64, lat_us: f64) {
        acc.record((done_ns / BIN_NS) as usize, lat_us, None, 0.0, true, 4096, bins);
    }

    fn result_of(mut accs: Vec<WorkerAcc>, bins: &Bins, el: f64, spec: &TestSpec) -> TestResult {
        for a in accs.iter_mut() {
            a.flush(bins);
        }
        let workers = accs.into_iter().map(|acc| WorkerOut { acc, secs: el, traffic: Traffic::default(), info: WorkerInfo { qd: spec.qd, ..Default::default() }, cpu_ok: true, leaked: false }).collect();
        let b: Vec<u64> = bins.bytes_vec();
        build_result(PassInput { spec, el, workers, bins: b, lat_stamp: "batch", judge_qd: false, affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: false, sec_lat: bins.secs_vec().0, sec_ns: bins.secs_vec().1, point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops: vec![], late_ops: 0, first_done_s: None })
    }

    /// A one-worker pass whose completions are 10 ms apart, with the given latencies.
    fn pass_from_lats(lats: &[f64]) -> TestResult {
        let bins = Bins::new();
        let mut acc = WorkerAcc::new();
        for (i, lat) in lats.iter().enumerate() {
            put(&mut acc, &bins, (i as u64 + 1) * 10 * MS, *lat);
        }
        result_of(vec![acc], &bins, 2.0, &spec1())
    }

    /// The fine histogram a result's saved `hist64` stands for.
    fn expand64(h: &[(u32, u64)]) -> Vec<u64> {
        let mut f = vec![0u64; LAT_BUCKETS];
        for (i, c) in h {
            f[*i as usize] += c;
        }
        f
    }

    fn sample_stddev(v: &[f64]) -> f64 {
        let n = v.len() as f64;
        let mean = v.iter().sum::<f64>() / n;
        (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt()
    }

    #[test]
    fn deep_tail_fields_are_read_from_the_saved_histogram() {
        let r = pass_from_lats(&[10.0, 20.0, 30.0, 40.0, 5000.0]);
        let fine = expand64(&r.hist64);
        assert_eq!(r.p9999999_us, pct(&fine, 0.9999999));
        assert_eq!(r.p99999999_us, pct(&fine, 0.99999999));
        assert_eq!(r.p999999999_us, pct(&fine, 0.999999999));
        assert!(r.too_few_ios.contains(&"p99.9999999".to_string()), "5 IOs cannot back 9 nines");
        assert!(r.flags.contains(&FLAG_TOO_FEW_IOS.to_string()));
    }

    #[test]
    fn stddev_is_the_sample_stddev_over_both_workers_and_the_saved_histogram_recomputes_the_percentiles() {
        let bins = Bins::new();
        let (mut a, mut b) = (WorkerAcc::new(), WorkerAcc::new());
        let (la, lb) = ([100.0, 200.0, 300.0], [400.0, 250.0, 1000.0, 50.0]);
        for (i, lat) in la.iter().enumerate() {
            put(&mut a, &bins, (i as u64 + 1) * 10 * MS, *lat);
        }
        for (i, lat) in lb.iter().enumerate() {
            put(&mut b, &bins, (i as u64 + 1) * 10 * MS + 5 * MS, *lat);
        }
        let all: Vec<f64> = la.iter().chain(lb.iter()).cloned().collect();
        let r = result_of(vec![a, b], &bins, 0.5, &spec1());
        let want = sample_stddev(&all);
        let got = r.lat_stddev_us.expect("stddev with seven samples");
        assert!((got - want).abs() < 1e-9, "stddev {got} vs two-pass {want}");
        let fine = expand64(&r.hist64);
        assert_eq!(fine.iter().sum::<u64>(), 7, "the saved histogram holds every completion");
        assert_eq!(pct(&fine, 0.5), r.p50_us);
        assert_eq!(pct(&fine, 0.99), r.p99_us);
        assert_eq!(pct(&fine, 0.999), r.p999_us);
        assert!(r.hist64.iter().any(|(i, _)| i % 8 != 0), "buckets off the 8-per-octave grid are kept");
    }

    #[test]
    fn one_sample_has_no_stddev() {
        let r = pass_from_lats(&[500.0]);
        assert!(r.lat_stddev_us.is_none());
    }

    #[test]
    fn pooled_percentiles_are_the_percentiles_of_the_merged_histogram() {
        let r1 = pass_from_lats(&[100.0, 120.0, 900.0]);
        let r2 = pass_from_lats(&[150.0, 5000.0, 70.0, 80.0]);
        let pooled = pool_passes(&[r1.clone(), r2.clone()]).expect("two passes pool");
        let mut merged = expand64(&r1.hist64);
        for (m, v) in merged.iter_mut().zip(expand64(&r2.hist64)) {
            *m += v;
        }
        assert_eq!(pooled.ops, 7);
        assert_eq!(pooled.passes, 2);
        assert_eq!(pooled.p50_us, pct(&merged, 0.50));
        assert_eq!(pooled.p99_us, pct(&merged, 0.99));
        let all = [100.0, 120.0, 900.0, 150.0, 5000.0, 70.0, 80.0];
        let mean = all.iter().sum::<f64>() / 7.0;
        assert!((pooled.avg_us - mean).abs() < 1e-9, "pooled mean {} vs {mean}", pooled.avg_us);
        assert!((pooled.stddev_us.unwrap() - sample_stddev(&all)).abs() < 1e-6, "pooled stddev {:?}", pooled.stddev_us);
        assert!(pool_passes(&[r1]).is_none(), "one pass has nothing to pool");
    }

    #[test]
    fn per_second_series_counts_and_percentiles_each_second_on_its_own() {
        let bins = Bins::new();
        let mut acc = WorkerAcc::new();
        for i in 0..10u64 {
            put(&mut acc, &bins, i * 50 * MS, 1000.0);
        }
        for i in 0..10u64 {
            put(&mut acc, &bins, 1000 * MS + i * 50 * MS, 4000.0);
        }
        let r = result_of(vec![acc], &bins, 2.0, &spec1());
        assert_eq!(r.lat_per_s.len(), 2, "two seconds with completions");
        assert_eq!((r.lat_per_s[0].ops, r.lat_per_s[1].ops), (10, 10));
        assert!((r.lat_per_s[0].mean_us - 1000.0).abs() < 1e-9 && (r.lat_per_s[1].mean_us - 4000.0).abs() < 1e-9);
        // The per-second percentiles sit on the 8-per-octave grid: within one bucket (about 9%) of the true value.
        assert!((r.lat_per_s[0].p50_us / 1000.0 - 1.0).abs() < 0.10, "p50 {}", r.lat_per_s[0].p50_us);
        assert!((r.lat_per_s[1].p99_us / 4000.0 - 1.0).abs() < 0.10, "p99 {}", r.lat_per_s[1].p99_us);
        assert_eq!(r.lat_per_s[1].s, 1);
    }

    #[test]
    fn two_workers_per_second_latency_is_the_sum_of_both() {
        let bins = Bins::new();
        let (mut a, mut b) = (WorkerAcc::new(), WorkerAcc::new());
        put(&mut a, &bins, 10 * MS, 100.0);
        put(&mut b, &bins, 20 * MS, 300.0);
        let r = result_of(vec![a, b], &bins, 1.0, &spec1());
        assert_eq!(r.lat_per_s.len(), 1);
        assert_eq!(r.lat_per_s[0].ops, 2);
        assert!((r.lat_per_s[0].mean_us - 200.0).abs() < 1e-9);
    }

    #[test]
    fn steady_verdict_follows_the_judged_metric_and_names_it() {
        let flat = vec![100.0; 5];
        let drift = vec![100.0, 50.0, 100.0, 50.0, 100.0];
        let mut r = pass_from_lats(&[100.0]);
        apply_steady_window(&mut r, &flat, 5, &drift, "iops");
        assert_eq!(r.steady_state.as_deref(), Some("not_reached"), "IOPS swings although MB/s is flat");
        assert_eq!(r.steady_metric.as_deref(), Some("iops"));
        assert_eq!(r.steady_judged_rounds.as_deref(), Some(&drift[..]));
        let mut r2 = pass_from_lats(&[100.0]);
        apply_steady_window(&mut r2, &drift, 5, &flat, "lat_p99");
        assert_eq!(r2.steady_state.as_deref(), Some("reached"), "p99 flat settles even though MB/s swings");
        assert_eq!(r2.steady_metric.as_deref(), Some("lat_p99"));
        // The headline MB/s stays the window mean of the MB/s rounds (the last five of the drift series: 80).
        assert!((r2.mbps - 80.0).abs() < 1e-9, "headline {}", r2.mbps);
    }

    #[test]
    fn steady_metric_is_refused_before_io_when_it_cannot_run() {
        let mut s = spec1();
        assert!(check_steady_metric(&s, Stats::Full).is_ok(), "no metric asked: nothing to refuse");
        s.steady_metric = Some("iops".into());
        assert!(check_steady_metric(&s, Stats::Full).is_err(), "a metric without steady state has nothing to judge");
        s.steady = Some(5);
        assert!(check_steady_metric(&s, Stats::Full).is_ok());
        s.steady_metric = Some("bogus".into());
        assert!(check_steady_metric(&s, Stats::Full).is_err(), "unknown metric");
        s.steady_metric = Some("lat_p99".into());
        assert!(check_steady_metric(&s, Stats::Full).is_ok());
        assert!(check_steady_metric(&s, Stats::Lean).is_err(), "lean accounting keeps no latency to judge");
    }

    #[test]
    fn first_done_counts_only_the_bytes_moved_before_the_first_worker_finished() {
        let spec = TestSpec { split_bytes: true, ..spec1() };
        let w = WorkerOut { acc: WorkerAcc::new(), secs: 0.5, traffic: Traffic::default(), info: WorkerInfo::default(), cpu_ok: true, leaked: false };
        let r = build_result(PassInput { spec: &spec, el: 0.5, workers: vec![w], bins: vec![1000; 5], lat_stamp: "batch", judge_qd: false, affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: true, sec_lat: vec![], sec_ns: vec![], point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops: vec![], late_ops: 0, first_done_s: Some(0.2) });
        assert_eq!(r.first_done_s, Some(0.2));
        assert_eq!(r.first_done_mbps, Some(10_000.0), "two 100 ms bins of 1000 bytes over 0.2 s");
        let none = build_result(PassInput { spec: &spec, el: 0.5, workers: vec![], bins: vec![1000; 5], lat_stamp: "batch", judge_qd: false, affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: true, sec_lat: vec![], sec_ns: vec![], point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops: vec![], late_ops: 0, first_done_s: None });
        assert!(none.first_done_mbps.is_none(), "no first-done stamp, no figure");
    }

    #[test]
    fn first_done_counts_the_partial_bin_pro_rata_so_the_divisor_matches_the_bytes() {
        let spec = TestSpec { split_bytes: true, ..spec1() };
        let run = |f: f64| {
            let w = WorkerOut { acc: WorkerAcc::new(), secs: 0.5, traffic: Traffic::default(), info: WorkerInfo::default(), cpu_ok: true, leaked: false };
            build_result(PassInput { spec: &spec, el: 0.5, workers: vec![w], bins: vec![1000; 5], lat_stamp: "batch", judge_qd: false, affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: true, sec_lat: vec![], sec_ns: vec![], point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops: vec![], late_ops: 0, first_done_s: Some(f) })
        };
        // 0.25 s: two whole 100 ms bins (2000 bytes) and half of the third (500): 2500 bytes over 0.25 s. The bins
        // used to cover only 0.2 s, which gave 8000 B/s.
        assert_eq!(run(0.25).first_done_mbps, Some(10_000.0));
        // 0.05 s: half of the first bin.
        assert_eq!(run(0.05).first_done_mbps, Some(10_000.0));
    }
}

#[cfg(test)]
mod eb_stats_rounds {
    use super::*;

    fn spec1() -> TestSpec {
        TestSpec { name: "eb".into(), bs: 4096, qd: 1, threads: 1, read_pct: 100, ..Default::default() }
    }

    #[test]
    fn round_values_read_each_metric_from_its_own_shared_bins() {
        let bins = Bins::new();
        // Bins 0..10 (second 0): 3 requests of 4 KiB each.
        for b in 0..10 {
            bins.set_bin(b, 3 * 4096, 3);
        }
        // Second 0: 10 requests at 1000 µs; second 1: 20 requests at 3000 µs.
        bins.set_sec(0, coarse_bucket(1000.0), 10, 10 * 1_000_000);
        bins.set_sec(1, coarse_bucket(3000.0), 20, 20 * 3_000_000);
        // A round of 20 bins (2 s): 30 requests, 122880 bytes.
        assert_eq!(round_value(&bins, "iops", 0, 20), 15.0, "30 requests over 2 s");
        assert_eq!(round_value(&bins, "mbps", 0, 20), 61_440.0, "122880 bytes over 2 s");
        let mean = round_value(&bins, "lat_mean", 0, 20);
        assert!((mean - 70_000.0 / 30.0).abs() < 1e-6, "mean {mean}");
        let p99 = round_value(&bins, "lat_p99", 0, 20);
        assert!((p99 / 3000.0 - 1.0).abs() < 0.10, "p99 {p99} sits on the 3000 us bucket");
        // A round with no completions is 0 for every metric.
        assert_eq!(round_value(&bins, "lat_p99", 30, 10), 0.0);
        assert_eq!(round_value(&bins, "iops", 30, 10), 0.0);
    }

    fn measured(lats: &[f64], warm: bool) -> TestResult {
        let bins = Bins::new();
        let mut acc = WorkerAcc::new();
        for (i, l) in lats.iter().enumerate() {
            acc.record(i / 2, *l, None, 0.0, true, 4096, &bins);
        }
        acc.flush(&bins);
        let b: Vec<u64> = bins.bytes_vec();
        let (sec_lat, sec_ns) = bins.secs_vec();
        let _ = warm;
        let w = WorkerOut { acc, secs: 1.0, traffic: Traffic::default(), info: WorkerInfo::default(), cpu_ok: true, leaked: false };
        let spec = spec1();
        build_result(PassInput { spec: &spec, el: 1.0, workers: vec![w], bins: b, lat_stamp: "batch", judge_qd: false, affinity: Affinity::None, affinity_start: 0, affinity_note: None, pattern: "random", sys_cpu: vec![], steady: None, steady_at: 0.0, start_wall: 1, end_wall: 2, split: false, sec_lat, sec_ns, point_bins: 1, sec_span: 1, sec_total: 0, late_bytes: 0, bin_ops: vec![], late_ops: 0, first_done_s: None })
    }

    #[test]
    fn combine_passes_pools_the_measured_passes_and_ignores_the_warm_up() {
        let warm = measured(&[9000.0; 4], true);
        let combined = crate::bench::runner::combine_passes(Some(warm), vec![measured(&[100.0, 200.0], false), measured(&[300.0, 400.0, 500.0], false)]).expect("two measured passes");
        let pooled = combined.pooled_lat.expect("pooled over the two measured passes");
        assert_eq!(pooled.passes, 2);
        assert_eq!(pooled.ops, 5, "the warm-up's four requests are not pooled");
        assert!((pooled.avg_us - 300.0).abs() < 1e-9, "mean {}", pooled.avg_us);
        assert_eq!(combined.latency_source, "fastest_pass");
    }

    #[test]
    fn zero_completed_ops_reports_zero_iops_and_zero_mean_latency() {
        let bins = Bins::new();
        let w = WorkerOut {
            acc: WorkerAcc::new(),
            secs: 2.0,
            traffic: Traffic::default(),
            info: WorkerInfo::default(),
            cpu_ok: true,
            leaked: false,
        };
        let spec = spec1();
        let res = build_result(PassInput {
            spec: &spec,
            el: 2.0,
            workers: vec![w],
            bins: bins.bytes_vec(),
            lat_stamp: "batch",
            judge_qd: false,
            affinity: Affinity::None,
            affinity_start: 0,
            affinity_note: None,
            pattern: "random",
            sys_cpu: vec![],
            steady: None,
            steady_at: 0.0,
            start_wall: 1,
            end_wall: 2,
            split: false,
            sec_lat: vec![],
            sec_ns: vec![],
            point_bins: 1,
            sec_span: 1,
            sec_total: 0,
            late_bytes: 0,
            bin_ops: vec![],
            late_ops: 0,
            first_done_s: None,
        });
        assert_eq!(res.ops_r + res.ops_w, 0);
        assert_eq!(res.iops, 0.0);
        assert_eq!(res.lat_avg_us, 0.0);
        assert_eq!(res.mbps, 0.0);
    }

    #[test]
    fn series_plus_tail_conserves_bytes_and_ops_with_partial_bin() {
        let bins = vec![1000, 2000, 3000, 500];
        let (series, tail, last_ms) = build_series_at(&bins, 0.34, 100);
        assert_eq!(series.len(), 3);
        assert_eq!(tail, 500);
        assert_eq!(last_ms, Some(40));
        let reconstructed_whole: f64 = series.iter().map(|bps| bps * 0.1).sum();
        assert!((reconstructed_whole + tail as f64 - 6500.0).abs() < 1e-6);
    }
}

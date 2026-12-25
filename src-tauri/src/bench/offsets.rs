use super::*;

/// Stateful, bounded per-worker locality. Parameters are MiB except for the sequential percentage.
pub(super) enum Locality {
    Shuffle { base: u64, left: u64, width: u64, slots: u64, map: NoRepeatMap },
    Chunk { pos: u64, left: u64, width: u64, slots: u64 },
    Mixed { pos: u64, pct: u64, slots: u64 },
}

impl Locality {
    pub(super) fn new(raw: Option<&str>, slots: u64, step: u64, seed: u64) -> Option<Self> {
        let (kind, n) = raw?.trim().split_once(':')?;
        let n = n.parse::<u32>().ok()? as u64;
        let width = ((n << 20) / step).clamp(1, slots);
        match kind {
            "shuffle" => Some(Self::Shuffle { base: 0, left: width, width, slots, map: NoRepeatMap::new(width, seed) }),
            "chunk" => Some(Self::Chunk { pos: 0, left: 0, width, slots }),
            "sequential" => Some(Self::Mixed { pos: 0, pct: n, slots }),
            _ => None,
        }
    }

    pub(super) fn next(&mut self, rng: &mut Xor) -> u64 {
        match self {
            Self::Shuffle { base, left, width, slots, map } => {
                if *left == 0 {
                    *base = (*base + map.n) % *slots;
                    *left = (*width).min(*slots - *base);
                    *map = NoRepeatMap::new(*left, rng.next());
                }
                *left -= 1;
                *base + map.next()
            }
            Self::Chunk { pos, left, width, slots } => {
                if *left == 0 {
                    *pos = below(rng.next(), *slots - *width + 1);
                    *left = *width;
                }
                *left -= 1;
                *pos += 1;
                *pos - 1
            }
            Self::Mixed { pos, pct, slots } => {
                if below(rng.next(), 100) >= *pct { return below(rng.next(), *slots); }
                let slot = *pos;
                *pos = (*pos + 1) % *slots;
                slot
            }
        }
    }
}

#[test]
fn consumer_locality_windows() {
    let mut rng = Xor(17);
    let mut shuffle = Locality::new(Some("shuffle:4"), 11, 1 << 20, 72).unwrap();
    for _ in 0..2 {
        for (start, len) in [(0, 4), (4, 4), (8, 3)] {
            let mut actual: Vec<_> = (0..len).map(|_| shuffle.next(&mut rng)).collect();
            actual.sort_unstable();
            assert_eq!(actual, (start..start + len).collect::<Vec<_>>());
        }
    }
    let mut chunk = Locality::new(Some("chunk:3"), 13, 1 << 20, 42).unwrap();
    for _ in 0..100 {
        let first = chunk.next(&mut rng);
        assert!(first <= 10);
        assert_eq!(chunk.next(&mut rng), first + 1);
        assert_eq!(chunk.next(&mut rng), first + 2);
    }
    assert!(check_dist("shuffle:0").is_err());
    assert!(check_dist("sequential:101").is_err());
}

/// Active byte range `[base_off, base_off + slots_n * step)` for `offset_mb`, `range_mb`, and `align`.
pub(super) fn active_range(size: u64, bs: u64, offset_mb: Option<u64>, range_mb: Option<u64>, align: Option<u64>) -> (u64, u64, u64) {
    let step = align.unwrap_or(bs).max(512);
    let base = offset_mb.unwrap_or(0).saturating_mul(1 << 20).min(size.saturating_sub(bs));
    let base = (base / step) * step;
    let avail = size.saturating_sub(base);
    let len = range_mb.map_or(avail, |m| m.saturating_mul(1 << 20).min(avail)).max(bs);
    let slots_n = (len.saturating_sub(bs) / step + 1).max(1);
    (base, step, slots_n)
}

/// Bijective Feistel permutation over `0..n` (cycle-walking) for `norandommap` no-repeat random offsets.
pub(super) struct NoRepeatMap {
    pub(super) n: u64,
    pub(super) mask: u64,
    pub(super) half_bits: u32,
    pub(super) half_mask: u64,
    pub(super) key: u64,
    pub(super) cursor: u64,
}
impl NoRepeatMap {
    pub(super) fn new(n: u64, seed: u64) -> Self {
        let bits = (64 - n.max(2).saturating_sub(1).leading_zeros()).max(2);
        let bits = if bits % 2 == 1 { bits + 1 } else { bits };
        let half_bits = bits / 2;
        let mask = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
        let half_mask = (1u64 << half_bits) - 1;
        Self { n: n.max(1), mask, half_bits, half_mask, key: seed | 1, cursor: 0 }
    }
    pub(super) fn permute(&self, v: u64) -> u64 {
        let mut l = (v >> self.half_bits) & self.half_mask;
        let mut r = v & self.half_mask;
        for round in 0..4u64 {
            let f = r.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(self.key ^ (round << 16));
            let f = ((f ^ (f >> 17)).wrapping_mul(0xBF58_476D_1CE4_E5B9)) & self.half_mask;
            let next_r = l ^ f;
            l = r;
            r = next_r;
        }
        ((l << self.half_bits) | r) & self.mask
    }
    pub(super) fn next(&mut self) -> u64 {
        if self.n <= 1 {
            return 0;
        }
        loop {
            let idx = self.cursor;
            self.cursor = (self.cursor + 1) & self.mask;
            let p = self.permute(idx);
            if p < self.n {
                return p;
            }
        }
    }
}

/// fio's multi-zone form `zoned:<access>/<space>:<access>/<space>...`: 2 to 8 zones, each part a whole percentage 1 to 99,
/// the access shares adding up to 100 and the space shares adding up to 100 (fio 3.43 HOWTO, `random_distribution`).
/// Returns `(access_pct, space_pct)` per zone, first zone at the start of the range.
pub(super) fn parse_zones(arg: &str) -> Result<Vec<(u64, u64)>, String> {
    let mut zones = Vec::new();
    for part in arg.split(':') {
        let bad = || format!("zone \"{part}\" must be <access%>/<space%>, both whole numbers 1 to 99");
        let (a, s) = part.trim().split_once('/').ok_or_else(bad)?;
        let (a, s): (u64, u64) = (a.trim().parse().map_err(|_| bad())?, s.trim().parse().map_err(|_| bad())?);
        if !(1..=99).contains(&a) || !(1..=99).contains(&s) {
            return Err(bad());
        }
        zones.push((a, s));
    }
    if !(2..=8).contains(&zones.len()) {
        return Err("a multi-zone distribution takes 2 to 8 zones".into());
    }
    let (sa, ss): (u64, u64) = (zones.iter().map(|z| z.0).sum(), zones.iter().map(|z| z.1).sum());
    if sa != 100 || ss != 100 {
        return Err(format!("the access shares add up to {sa}% and the space shares to {ss}%; each must be 100%"));
    }
    Ok(zones)
}

/// One slot drawn from a multi-zone distribution: a zone by its access share, then a slot inside that zone's span of the
/// range (every zone holds at least one slot; the last zone takes what is left).
fn pick_zoned_multi(x: &mut Xor, slots_n: u64, zones: &[(u64, u64)]) -> u64 {
    let r = x.next() % 100;
    let (mut acc_a, mut start) = (0u64, 0u64);
    for (i, &(a, sp)) in zones.iter().enumerate() {
        acc_a += a;
        let last = i + 1 == zones.len();
        let len = if last {
            slots_n.saturating_sub(start).max(1)
        } else {
            // Leave one slot for each zone after this one.
            let want = ((slots_n as u128 * sp as u128) / 100).max(1) as u64;
            want.min(slots_n.saturating_sub(start).saturating_sub((zones.len() - 1 - i) as u64)).max(1)
        };
        if r < acc_a || last {
            return (start + below(x.next(), len)).min(slots_n - 1);
        }
        start += len;
    }
    0
}

/// Checks a non-uniform distribution the way `pick_dist` will read it: the kind is known, and the parameter is present, a
/// number, and inside the range its generator takes. Nothing is replaced or clamped, so the run uses the value typed.
pub(super) fn check_dist(raw: &str) -> Result<(), String> {
    if raw == "paired-copy" { return Ok(()); }
    let (kind, arg) = raw.split_once(':').unwrap_or((raw, ""));
    if matches!(kind, "shuffle" | "chunk" | "sequential") {
        let max = if kind == "sequential" { 100 } else { u32::MAX };
        return match arg.parse::<u32>() {
            Ok(v) if v > 0 && v <= max => Ok(()),
            _ => Err(format!("{kind} needs a whole number from 1 to {max}")),
        };
    }
    let kind_lc = kind.trim().to_ascii_lowercase();
    if kind_lc == "cbw" {
        return if arg.trim().is_empty() { Ok(()) } else { Err(format!("\"{raw}\" takes no argument; the CBW access ranges are fixed by SNIA PTS 13.2 Table 13-2: use cbw")) };
    }
    if kind_lc == "zoned" && arg.contains(':') {
        return parse_zones(arg).map(|_| ()).map_err(|e| format!("\"{raw}\": {e}"));
    }
    if kind_lc == "zoned" {
        let Some((hot_s, zone_s)) = arg.trim().split_once('/') else {
            return Err(format!("\"{raw}\" needs hot/zone percentages; use zoned:<hot>/<zone> (e.g. zoned:80/20)"));
        };
        let hot: u32 = hot_s.trim().parse().map_err(|_| format!("\"{raw}\" needs whole percentages 1..=99; use zoned:<hot>/<zone>"))?;
        let zone: u32 = zone_s.trim().parse().map_err(|_| format!("\"{raw}\" needs whole percentages 1..=99; use zoned:<hot>/<zone>"))?;
        if !(1..=99).contains(&hot) || !(1..=99).contains(&zone) {
            return Err(format!("\"{raw}\" is out of range (1..=99 for both hot and zone); use zoned:<hot>/<zone>"));
        }
        return Ok(());
    }
    let (lo, hi, form) = match kind_lc.as_str() {
        "zipf" => (0.01, 10.0, "zipf:<theta>, theta from 0.01 to 10"),
        "pareto" => (0.1, 10.0, "pareto:<h>, h from 0.1 to 10"),
        "normal" => (0.01, 1.0, "normal:<sigma>, sigma from 0.01 to 1"),
        _ => return Err(format!("unknown distribution \"{raw}\"; use uniform, zipf:<theta>, pareto:<h>, normal:<sigma> or zoned:<hot>/<zone>")),
    };
    // Plain decimal only (digits with at most one point, e.g. 1.2, .5, 1.): the syntax the profile export writes, so a value
    // fio would read differently (1e0, +1, inf, NaN) is refused here rather than run.
    let arg = arg.trim();
    let plain = arg.chars().all(|c| c.is_ascii_digit() || c == '.') && arg.matches('.').count() <= 1 && arg.chars().any(|c| c.is_ascii_digit());
    if !plain {
        return Err(format!("\"{raw}\" needs a plain decimal number; use {form}"));
    }
    let v: f64 = arg.parse().map_err(|_| format!("\"{raw}\" needs a number; use {form}"))?;
    if !(lo..=hi).contains(&v) {
        return Err(format!("\"{raw}\" is out of range; use {form}"));
    }
    Ok(())
}

/// Random slot index according to fio `random_distribution`: "uniform", "zipf:<theta>", "pareto:<h>", "normal:<sigma>".
/// Every run reaches this with a parameter `check_dist` accepted (`run_test` checks the row first).
/// CBW LBA groups (SNIA PTS 13.2 2.1.4, Table 13-2): the share of accesses per group, in percent, and the group sizes as
/// percent of the ActiveRange. Group A is the first 5%, B the next 15%, C the remaining 80%.
pub const CBW_GROUP_ACCESS_PCT: [u64; 3] = [50, 30, 20];
pub const CBW_GROUP_SIZE_PCT: [u64; 2] = [5, 20];

/// Where the CBW groups end, in slots: (end of A, end of B). Each group holds at least one slot when `slots_n` is 3 or more.
pub(super) fn cbw_zone_bounds(slots_n: u64) -> (u64, u64) {
    let a = (slots_n * CBW_GROUP_SIZE_PCT[0] / 100).clamp(1, slots_n - 2);
    let b = (slots_n * CBW_GROUP_SIZE_PCT[1] / 100).clamp(a + 1, slots_n - 1);
    (a, b)
}

/// Whether a row's distribution is the CBW draw ("cbw", no argument), the one that needs the request's size first.
pub(super) fn is_cbw_dist(raw: Option<&str>) -> bool {
    raw.is_some_and(|s| s.split_once(':').unwrap_or((s, "")).0.trim().eq_ignore_ascii_case("cbw"))
}

/// One CBW access slot (Table 13-2): 50% of draws in group A, 30% in B, 20% in C, uniform within each group. Fewer than three
/// slots cannot hold three groups, so they fall back to a uniform draw.
pub(super) fn cbw_slot(x: &mut Xor, slots_n: u64) -> u64 {
    if slots_n < 3 {
        return below(x.next(), slots_n.max(1));
    }
    let (a, b) = cbw_zone_bounds(slots_n);
    let r = x.next() % 100;
    if r < CBW_GROUP_ACCESS_PCT[0] {
        below(x.next(), a)
    } else if r < CBW_GROUP_ACCESS_PCT[0] + CBW_GROUP_ACCESS_PCT[1] {
        a + below(x.next(), b - a)
    } else {
        b + below(x.next(), slots_n - b)
    }
}

/// CBW byte offset of one I/O of `size` bytes (13.2 2.1.4, Table 13-2): the access groups are drawn in bytes over the
/// active range `range_bytes` (A = first 5%, B = next 15%, C = the rest; 50/30/20% of accesses), and the offset is aligned
/// down to `size` rounded up to the logical sector (`sector`, at least 512). Returns an offset in `0..=range_bytes - size`
/// (0 when the range does not hold the I/O).
pub(super) fn cbw_byte_offset(x: &mut Xor, range_bytes: u64, size: u64, sector: u64) -> u64 {
    let align = size.div_ceil(sector.max(512)) * sector.max(512);
    let span = range_bytes.saturating_sub(size);
    if span == 0 {
        return 0;
    }
    let a = span / 100 * CBW_GROUP_SIZE_PCT[0];
    // CBW_GROUP_SIZE_PCT[1] is where group B ends (20% of the range), not B's own size.
    let b = span / 100 * CBW_GROUP_SIZE_PCT[1];
    let r = x.next() % 100;
    let raw = if r < CBW_GROUP_ACCESS_PCT[0] {
        below(x.next(), a.max(1))
    } else if r < CBW_GROUP_ACCESS_PCT[0] + CBW_GROUP_ACCESS_PCT[1] {
        a + below(x.next(), (b - a).max(1))
    } else {
        b + below(x.next(), (span - b).max(1))
    };
    (raw.min(span) / align) * align
}

pub(super) fn pick_dist(x: &mut Xor, slots_n: u64, dist: Option<&str>) -> u64 {
    if slots_n <= 1 {
        return 0;
    }
    let Some(raw) = dist.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("uniform")) else {
        return below(x.next(), slots_n);
    };
    let mut u = || ((x.next() >> 11) as f64 + 0.5) / ((1u64 << 53) as f64);
    let (kind, arg) = raw.split_once(':').unwrap_or((raw, ""));
    if kind.trim().eq_ignore_ascii_case("cbw") {
        return cbw_slot(x, slots_n);
    }
    if kind.trim().eq_ignore_ascii_case("zoned") && arg.contains(':') {
        return match parse_zones(arg) {
            Ok(z) => pick_zoned_multi(x, slots_n, &z),
            Err(_) => below(x.next(), slots_n),
        };
    }
    if kind.trim().eq_ignore_ascii_case("zoned") {
        let (hot_s, zone_s) = arg.trim().split_once('/').unwrap_or(("80", "20"));
        let hot: u64 = hot_s.trim().parse().unwrap_or(80).clamp(1, 99);
        let zone: u64 = zone_s.trim().parse().unwrap_or(20).clamp(1, 99);
        let hot_slots = ((slots_n as u128 * zone as u128) / 100).max(1).min((slots_n - 1) as u128) as u64;
        let cold_slots = slots_n - hot_slots;
        return if (x.next() % 100) < hot {
            below(x.next(), hot_slots)
        } else {
            hot_slots + below(x.next(), cold_slots)
        };
    }
    let param: f64 = arg.parse().unwrap_or(1.1);
    let frac = match kind.to_ascii_lowercase().as_str() {
        "zipf" => {
            let theta = param.clamp(0.01, 10.0);
            let n = slots_n as f64;
            let alpha = 1.0 / (1.0 - theta);
            if (theta - 1.0).abs() < 1e-6 {
                (n.powf(u()) - 1.0) / n
            } else {
                let eta = (1.0 - (2.0 / n).powf(1.0 - theta)) / (1.0 - 1.0 / (1.0 + 0.5f64.powf(theta)));
                let uz = u();
                let z = (uz * n.powf(1.0 - theta) * eta + 1.0).powf(alpha);
                ((z - 1.0) / n).clamp(0.0, 0.999999999)
            }
        }
        "pareto" => {
            let h = param.clamp(0.1, 10.0);
            (1.0 - u().powf(1.0 / h)).clamp(0.0, 0.999999999)
        }
        "normal" => {
            let sigma = param.clamp(0.01, 1.0);
            let z = (-2.0 * u().ln()).sqrt() * (2.0 * std::f64::consts::PI * u()).cos();
            (0.5 + z * sigma).clamp(0.0, 0.999999999)
        }
        _ => return below(x.next(), slots_n),
    };
    ((frac * slots_n as f64) as u64).min(slots_n - 1)
}

/// Bytes at the head of each 4 KiB unit that the write tag (`tag_block`) owns. Compression never zeroes them, so the
/// tag cannot eat into the zeroed share.
pub(super) const TAG_BYTES: usize = 16;

/// Zeroes `compress_pct`% of every 4 KiB unit of `buf`, after the tag bytes, so compression-capable drives/tools see the
/// requested compressibility even when each write is tagged (the zeroed run is the target share of the unit, rounded).
pub(super) fn apply_compress_pct(buf: &mut [u8], pct: u32) {
    let pct = pct.min(100) as usize;
    if pct == 0 || buf.is_empty() {
        return;
    }
    for unit in buf.chunks_mut(4096) {
        let room = unit.len().saturating_sub(TAG_BYTES);
        let zero_len = ((unit.len() * pct + 50) / 100).min(room);
        unit[TAG_BYTES..TAG_BYTES + zero_len].fill(0);
    }
}

/// Conservative worst-case byte size of `invalid_buf[0..2]` for one region of `region_bytes` at `align_bs`.
pub(super) fn spr_invalid_buf_budget_bytes(region_bytes: u64, align_bs: u64) -> u64 {
    let writes = (region_bytes / align_bs.max(512)).max(1);
    writes.saturating_mul(2).saturating_mul(std::mem::size_of::<u64>() as u64)
}

/// Worst-case memory one SPRandom pass holds: the two invalidation queues of a region plus the per-region tables
/// (`compute_validity_dist` keeps three `f64` vectors and `invalid_pct` one `u32`). No fixed cap: a pass is refused only
/// when this does not fit the memory the machine has free.
pub(super) fn spr_memory_bytes(region_bytes: u64, align_bs: u64, regions: u32) -> u64 {
    spr_invalid_buf_budget_bytes(region_bytes, align_bs).saturating_add(u64::from(regions).saturating_mul(3 * 8 + 4))
}

/// SanDisk SPRandom preconditioning offset generator (ported from fio `sprandom.c` / `sprandom.h`).
pub(super) struct SprandomState {
    pub(super) physical_size: u64,
    pub(super) align_bs: u64,
    pub(super) num_regions: u32,
    pub(super) region_write_count: u64,
    pub(super) invalid_pct: Vec<u32>,
    pub(super) invalid_buf: [std::collections::VecDeque<u64>; 2],
    pub(super) invalid_count: [usize; 2],
    pub(super) current_region: u32,
    pub(super) curr_phase: usize,
    pub(super) writes_remaining: u64,
    pub(super) cache_sz: u64,
    pub(super) perm: NoRepeatMap,
    pub(super) perm_left: u64,
    pub(super) rng: Xor,
}
impl SprandomState {
    pub(super) fn compute_waf(op: f64) -> f64 {
        0.5 / op + 0.7
    }
    /// MODEL ESTIMATE, not measured: the validity of a region from the WAF model below (0.5 per OP unit + 0.7).
    pub(super) fn compute_gc_validity(waf: f64) -> f64 {
        1.0 - 1.0 / waf
    }
    /// MODEL ESTIMATE, not measured: the per-region validity distribution (fill percentages are estimated from it).
    pub(super) fn compute_validity_dist(n_regions: u32, op: f64) -> Vec<f64> {
        let n = n_regions.max(1) as usize;
        let waf = Self::compute_waf(op);
        let validity = Self::compute_gc_validity(waf);
        let v_lin: Vec<f64> = if n == 1 {
            vec![1.0]
        } else {
            (0..n).map(|i| 1.0 + (validity - 1.0) * (i as f64 / (n - 1) as f64)).collect()
        };
        let mut acc = Vec::with_capacity(n);
        let mut sum = 0.0;
        for &v in &v_lin {
            sum += 1.0 / v.max(1e-6);
            acc.push(sum);
        }
        let x0 = acc[0];
        let x1 = acc[n - 1];
        let mut resampled = Vec::with_capacity(n);
        // `acc` rises and `nx` rises with `i`, so the bracket search walks forward once: O(regions), any region count.
        let mut pos = 0usize;
        for i in 0..n {
            let nx = if n == 1 { x0 } else { x0 + (x1 - x0) * (i as f64 / (n - 1) as f64) };
            let y = if nx <= acc[0] {
                v_lin[0]
            } else if nx >= acc[n - 1] {
                v_lin[n - 1]
            } else {
                while pos + 2 < n && nx > acc[pos + 1] {
                    pos += 1;
                }
                let dx = acc[pos + 1] - acc[pos];
                if dx.abs() < 1e-9 { v_lin[pos] } else { v_lin[pos] + (v_lin[pos + 1] - v_lin[pos]) * ((nx - acc[pos]) / dx) }
            };
            resampled.push(y);
        }
        resampled.reverse();
        resampled
    }
    pub(super) fn physical_size(op: f64, logical_size: u64, align_bs: u64) -> u64 {
        let sz = logical_size.saturating_add((logical_size as f64 * op).ceil() as u64);
        sz - (sz % align_bs)
    }
    pub(super) fn new(logical_size: u64, align_bs: u64, op: f64, num_regions: u32, cache_sz: u64, seed: u64) -> Result<Self, String> {
        let op = op.clamp(0.01, 0.99);
        let num_regions = num_regions.max(1);
        let align_bs = align_bs.max(512);
        let physical_size = Self::physical_size(op, logical_size, align_bs);
        let region_sz = (physical_size / num_regions as u64).max(align_bs);
        if cache_sz > 0 && cache_sz > region_sz {
            return Err(format!("sprandom: cache_sz ({cache_sz}) must not exceed one region ({region_sz} bytes; equal is accepted)"));
        }
        let region_write_count = (region_sz / align_bs).max(1);
        let dist = Self::compute_validity_dist(num_regions, op);
        let invalid_pct = dist.into_iter().map(|v| ((1.0 - v) * 10000.0).round() as u32).collect();
        let logical_slots = (logical_size / align_bs).max(1);
        Ok(Self {
            physical_size,
            align_bs,
            num_regions,
            region_write_count,
            invalid_pct,
            invalid_buf: [std::collections::VecDeque::new(), std::collections::VecDeque::new()],
            invalid_count: [0, 0],
            current_region: 0,
            curr_phase: 0,
            writes_remaining: region_write_count,
            cache_sz,
            perm: NoRepeatMap::new(logical_slots, seed),
            perm_left: logical_slots,
            rng: Xor(seed | 1),
        })
    }
    pub(super) fn add_with_probability(&mut self, offset: u64, phase: usize) {
        let r = (self.rng.next() % 10001) as u32;
        let pct = self.invalid_pct[(self.current_region as usize).min(self.invalid_pct.len() - 1)];
        if r <= pct {
            self.invalid_buf[phase].push_back(offset);
            self.invalid_count[phase] += 1;
        }
    }
    pub(super) fn next_offset(&mut self) -> Option<u64> {
        let mut phase = self.curr_phase;
        if self.cache_sz == 0 {
            if let Some(off) = self.invalid_buf[phase].pop_front() {
                self.add_with_probability(off, phase ^ 1);
                return Some(off);
            }
        }
        if self.writes_remaining == 0 {
            if self.cache_sz > 0 {
                if let Some(off) = self.invalid_buf[phase].pop_front() {
                    self.add_with_probability(off, phase ^ 1);
                    return Some(off);
                }
            }
            if self.current_region >= self.num_regions {
                return None;
            }
            self.invalid_count[phase] = 0;
            self.current_region += 1;
            phase ^= 1;
            self.writes_remaining = self.region_write_count.saturating_sub(self.invalid_count[phase] as u64);
            self.curr_phase = phase;
        }
        if self.perm_left == 0 {
            if self.cache_sz > 0 {
                if let Some(off) = self.invalid_buf[phase].pop_front() {
                    return Some(off);
                }
            }
            return None;
        }
        self.perm_left -= 1;
        let off = self.perm.next() * self.align_bs;
        if self.writes_remaining > 0 {
            self.writes_remaining -= 1;
        }
        self.add_with_probability(off, phase ^ 1);
        Some(off)
    }
}

/// Runs SPRandom preconditioning across the prepared test file at QD32 (4 KiB random writes).
/// SPRandom needs at least one region; there is no upper bound here (the range's 4 KiB units and free memory bound it in
/// `sprandom_refusal`). Pure.
pub(super) fn spr_regions_refusal(regions: u32) -> Option<String> {
    if regions < 1 {
        return Some(format!("SPRandom regions {regions}: at least 1 region is needed"));
    }
    None
}

/// MODEL ESTIMATE, not a measurement: the bytes one SPRandom region covers for a range of `logical_size` at OP `op`, as
/// `SprandomState::new` computes it (physical size divided by the regions, at least one 4 KiB unit). Pure.
pub(super) fn spr_region_bytes(logical_size: u64, op: f64, regions: u32) -> u64 {
    let phys = SprandomState::physical_size(op.clamp(0.01, 0.99), logical_size, 4096);
    (phys / u64::from(regions.max(1))).max(4096)
}

/// Every SPRandom refusal that needs the range size, decided before any open, lock or write: at least one region, regions no
/// more than the 4 KiB units of the range, the pass's worst-case memory within `free_ram` (the machine's free memory now;
/// `None` when it cannot be read, then not checked), and the cache (MiB) no larger than one region (equal accepted). Pure.
pub(super) fn sprandom_refusal(logical_size: u64, op: f64, regions: u32, cache_mb: u64, free_ram: Option<u64>) -> Option<String> {
    if let Some(e) = spr_regions_refusal(regions) {
        return Some(e);
    }
    let units = SprandomState::physical_size(op.clamp(0.01, 0.99), logical_size, 4096) / 4096;
    if u64::from(regions) > units {
        return Some(format!("SPRandom regions {regions} exceed the {units} 4 KiB units of the range; use fewer regions or a larger size"));
    }
    let region = spr_region_bytes(logical_size, op, regions);
    let need = spr_memory_bytes(region, 4096, regions);
    if let Some(free) = free_ram.filter(|&f| need > f) {
        return Some(format!(
            "SPRandom needs up to {} MiB of memory for this range and region count (one region {:.1} MiB), and this machine has {} MiB free; use more regions, a smaller range or free some memory",
            need >> 20,
            region as f64 / 1_048_576.0,
            free >> 20
        ));
    }
    let cache = cache_mb.saturating_mul(1 << 20);
    if cache > 0 && cache > region {
        return Some(format!("SPRandom cache {cache_mb} MiB must not exceed one region (about {:.1} MiB, a model estimate from the range; equal is accepted). Use a smaller cache or fewer regions", region as f64 / 1_048_576.0));
    }
    None
}

#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub(super) fn run_sprandom_precondition(path: &Path, size: u64, o: &Opts, op: f64, regions: u32, cache_mb: u64, run_seed: u64, stop: &AtomicBool, traffic: &std::sync::Mutex<Traffic>, emit: &dyn Fn(BenchEvent)) -> Result<(), String> {
    let bs = 4096u64;
    let mut spr = SprandomState::new(size, bs, op, regions, cache_mb.saturating_mul(1 << 20), mix_seed(run_seed, u64::MAX, 0))?;
    let total_est = spr.physical_size.max(bs);
    let port_arg = if let Some((disk_no, ref exp_ser)) = o.physical {
        // The sprandom precondition is not a benchmark row, so it has no open mode to honor: no hint, as before.
        sys::open_physical_async(disk_no, true, o.unbuffered, o.write_through, false, exp_ser).map_err(|e| format!("Could not open {disk_name} for sprandom: {e}", disk_name = super::disk_label(disk_no)))?
    } else {
        let ident = o.ident.ok_or_else(|| "The test file was not prepared.".to_string())?;
        sys::open_async(path, true, o.unbuffered, o.write_through, ident).map_err(|e| format!("Could not open test file for sprandom: {e}"))?
    };
    // S1: same rule as the worker: the memory below is declared first and the port re-bound after it, so on every exit
    // (error return or panic) the port drains first, and a port that could not drain makes the memory leak.
    sys::set_flush_limit(&port_arg, o.flush_timeout_s);
    let io_arg = super::worker::Io::Port(port_arg);
    let leak = super::worker::leak_handle(&io_arg);
    // The preconditioning's leak (or crash) reaches the run record through the traffic totals, like a worker's.
    let _report_leak = super::worker::ReportLeak { total: traffic, leak: leak.clone() };

    let qd = 32usize;
    let mut x = Xor(mix_seed(run_seed, u64::MAX, 1));
    let mut bufs = super::worker::IoMem::new((0..qd).map(|_| {
        let mut a = Aligned::new(bs as usize);
        for c in a.slice().chunks_mut(8) {
            let v = x.next().to_le_bytes();
            c.copy_from_slice(&v[..c.len()]);
        }
        a
    }).collect::<Vec<Aligned>>(), leak.clone());
    let mut slots = super::worker::IoMem::new(bufs.iter_mut().map(|b| sys::Slot::new(b.slice().as_mut_ptr(), bs as u32)).collect::<Vec<Box<sys::Slot>>>(), leak);
    let io = io_arg;
    let super::worker::Io::Port(ref port) = io else { unreachable!() };
    let mut ents = sys::Entries::new(qd);
    let mut done: Vec<*mut sys::Slot> = Vec::with_capacity(qd);
    let slot_addresses: Vec<usize> = slots.iter_mut().map(|s| s.as_mut() as *mut sys::Slot as usize).collect();
    let mut written = 0u64;
    let mut last = Instant::now();
    crate::precondition::drive(qd, stop, || spr.next_offset(),
        |slot, off| unsafe { sys::submit(port, slots[slot].as_mut(), off + o.raw_edge, false) },
        || {
            sys::wait_with(port, &mut ents, &mut done, 100);
            done.iter().map(|&sp| {
                let slot = slot_addresses.iter().position(|&a| a == sp as usize).unwrap_or(qd);
                (slot, unsafe { sys::outcome(&*sp) }.map(|_| bs as u32).map_err(|e| e.to_string()))
            }).collect()
        },
        |bytes| {
            written += bytes;
            {
                let mut total = traffic.lock().unwrap_or_else(|e| e.into_inner());
                total.written += bytes;
                total.prepared += bytes;
            }
            if last.elapsed() > Duration::from_millis(200) {
                emit(BenchEvent::Prepare { pct: (written as f64 / total_est as f64 * 100.0).min(99.9) });
                last = Instant::now();
            }
        })?;
    emit(BenchEvent::Prepare { pct: 100.0 });
    Ok(())
}

#[cfg(test)]
mod cbw_draw_tests {
    use super::*;

    /// FNV-1a over the offsets `pick_dist` draws for each non-CBW distribution, with fixed seeds. The golden value was
    /// taken from the code before the CBW size-first draw was wired in: a non-CBW row's offset sequence must not move.
    #[test]
    fn non_cbw_offset_sequences_are_unchanged() {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for (i, dist) in [None, Some("uniform"), Some("zipf:0.9"), Some("zipf:1"), Some("pareto:1.5"), Some("normal:0.2"), Some("zoned:80/20")].into_iter().enumerate() {
            let mut rng = Xor(0x9E37_79B9_7F4A_7C15 ^ (i as u64 + 1));
            for _ in 0..5_000 {
                let s = pick_dist(&mut rng, 10_000, dist);
                h ^= s;
                h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        const GOLDEN: u64 = 0xdc81_9f1a_34bd_4f44;
        assert_eq!(h, GOLDEN, "non-CBW offset sequence moved (hash {h:#x})");
    }

    /// A CBW row over a size mix, drawn as the worker draws it (the size line first, then the offset aligned to that size):
    /// every offset is aligned to its own size rounded up to the sector, and the zones and size shares come out within a
    /// point of Table 13-2 and the mix at N = 200,000.
    #[test]
    fn cbw_size_mix_offsets_follow_table_13_2_within_one_point() {
        let range = 1u64 << 40;
        let sector = 512u64;
        let lines = [(512u64, 20u32), (4096, 50), (16384, 30)];
        let mut rng = Xor(0x2545_F491_4F6C_DD1D);
        let mut rng_size = Xor(0x9E37_79B9_7F4A_7C15);
        let n = 200_000u64;
        let (mut in_a, mut in_b, mut in_c) = (0u64, 0u64, 0u64);
        let mut per_line = [0u64; 3];
        for _ in 0..n {
            let (rlen, li) = size_for(&mut rng_size, Some(&lines), 16384);
            per_line[li] += 1;
            let off = cbw_byte_offset(&mut rng, range, rlen, sector);
            let align = rlen.div_ceil(sector) * sector;
            assert_eq!(off % align, 0, "size {rlen}: offset {off} is not aligned to {align}");
            assert!(off + rlen <= range, "size {rlen}: offset {off} runs past the range");
            let span = range - rlen;
            if off < span / 100 * CBW_GROUP_SIZE_PCT[0] {
                in_a += 1;
            } else if off < span / 100 * CBW_GROUP_SIZE_PCT[1] {
                in_b += 1;
            } else {
                in_c += 1;
            }
        }
        for (name, got, want) in [("A", in_a, 50.0), ("B", in_b, 30.0), ("C", in_c, 20.0)] {
            let share = got as f64 * 100.0 / n as f64;
            assert!((share - want).abs() < 1.0, "group {name}: {share:.2}% of accesses, Table 13-2 says {want}%");
        }
        for (i, want) in [20.0, 50.0, 30.0].into_iter().enumerate() {
            let share = per_line[i] as f64 * 100.0 / n as f64;
            assert!((share - want).abs() < 1.0, "size line {i}: {share:.2}% of requests, the mix says {want}%");
        }
    }

    /// A 4096-byte logical sector: a 3584-byte request's offset is aligned to 4096, not to its own size.
    #[test]
    fn cbw_size_mix_offsets_follow_the_logical_sector() {
        let range = 1u64 << 40;
        let lines = [(3584u64, 100u32)];
        let mut rng = Xor(0x1234_5678_9ABC_DEF1);
        let mut rng_size = Xor(0x0F0F_0F0F_1234_5679);
        for _ in 0..10_000 {
            let (rlen, _) = size_for(&mut rng_size, Some(&lines), 3584);
            let off = cbw_byte_offset(&mut rng, range, rlen, 4096);
            assert_eq!(off % 4096, 0, "offset {off} is not 4 KiB aligned");
            assert!(off + rlen <= range);
        }
    }

    /// A non-CBW row (uniform, zipf, pareto, normal, zoned) keeps the offset draw first: `is_cbw_dist` is false for each.
    #[test]
    fn only_the_cbw_distribution_is_size_first() {
        assert!(is_cbw_dist(Some("cbw")));
        assert!(is_cbw_dist(Some(" CBW ")));
        assert!(!is_cbw_dist(None));
        for d in ["uniform", "zipf:0.9", "pareto:1.5", "normal:0.2", "zoned:80/20"] {
            assert!(!is_cbw_dist(Some(d)), "{d} is not the CBW draw");
        }
    }
}

#[cfg(test)]
mod s1_tests {
    use super::*;

    /// S1: sprandom preconditioning runs end to end on a small file with its I/O memory in `IoMem` guards bound to the
    /// port's leak flag (a normal run frees the memory and writes the whole file).
    #[test]
    fn sprandom_precondition_runs_on_a_small_file() {
        let Some(dir) = crate::bench::scratch_dir("mapio-s1") else { return };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s1.tmp");
        let stop = AtomicBool::new(false);
        let traffic = std::sync::Mutex::new(Traffic::default());
        let size = 4u64 << 20;
        let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
        let id = prepare(&file, size, &o, 42, &stop, &traffic, &|_| {}).unwrap();
        let o = Opts { flush_timeout_s: None, ident: Some(id), ..o };
        let before = traffic.lock().unwrap().written;
        run_sprandom_precondition(&file, size, &o, 0.15, 4, 1, 7, &stop, &traffic, &|_| {}).unwrap();
        assert!(traffic.lock().unwrap().written > before, "preconditioning wrote data");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zoned_80_20_distribution_concentrates_accesses_in_hot_zone() {
        assert!(check_dist("zoned:80/20").is_ok());
        assert!(check_dist("zoned:0/20").is_err());
        assert!(check_dist("zoned:80/100").is_err());
        assert!(check_dist("zoned:80").is_err());
        let mut rng = Xor(12345);
        let slots = 1000u64;
        let mut in_hot = 0u64;
        let n = 10_000u64;
        for _ in 0..n {
            if pick_dist(&mut rng, slots, Some("zoned:80/20")) < 200 {
                in_hot += 1;
            }
        }
        assert!((7700..=8300).contains(&in_hot), "expected ~80% in first 20% of slots, got {in_hot}/{n}");
    }

    #[test]
    fn cbw_byte_offsets_align_to_each_size_and_stay_in_range() {
        let range = 40u64 << 30;
        let mut rng = Xor(0x9E37_79B9_7F4A_7C15);
        for &size in &[512u64, 1024, 1536, 2048, 2560, 3072, 3584, 4096, 8192, 16384, 32768, 65536] {
            for _ in 0..2_000 {
                let off = cbw_byte_offset(&mut rng, range, size, 512);
                assert_eq!(off % (size.div_ceil(512) * 512), 0, "size {size}: offset {off} is not aligned to its size");
                assert!(off + size <= range, "size {size}: offset {off} runs past the range");
            }
        }
        // A 4096-byte logical sector rounds 512 B and 3584 B up to 4096: offsets follow the sector, not the size.
        let off = cbw_byte_offset(&mut rng, range, 3584, 4096);
        assert_eq!(off % 4096, 0);
        // Tiny range: the I/O fits at 0 only.
        assert_eq!(cbw_byte_offset(&mut rng, 64 * 1024, 65536, 512), 0);
    }

    #[test]
    fn cbw_byte_offsets_follow_table_13_2_by_bytes() {
        let range = 1u64 << 40;
        let mut rng = Xor(0x2545_F491_4F6C_DD1D);
        let n = 200_000u64;
        let (mut a, mut b) = (0u64, 0u64);
        for _ in 0..n {
            let off = cbw_byte_offset(&mut rng, range, 4096, 512);
            if off < range / 100 * 5 {
                a += 1;
            } else if off < range / 100 * 20 {
                b += 1;
            }
        }
        let (sa, sb) = (a as f64 / n as f64, b as f64 / n as f64);
        assert!((sa - 0.50).abs() < 0.01, "group A got {sa}, expected 50%");
        assert!((sb - 0.30).abs() < 0.01, "group B got {sb}, expected 30%");
    }

    #[test]
    fn cbw_groups_follow_table_13_2_within_one_percent() {
        assert!(check_dist("cbw").is_ok());
        assert!(check_dist("cbw:5/15").is_err(), "the CBW groups take no argument");
        let slots = 10_000u64;
        let (a, b) = cbw_zone_bounds(slots);
        assert_eq!((a, b), (500, 2000), "A is the first 5% of the ActiveRange, B the next 15%");
        let mut rng = Xor(0x2545_F491_4F6C_DD1D);
        let n = 200_000u64;
        let (mut in_a, mut in_b, mut in_c) = (0u64, 0u64, 0u64);
        for _ in 0..n {
            let s = pick_dist(&mut rng, slots, Some("cbw"));
            assert!(s < slots, "slot {s} outside the ActiveRange");
            if s < a {
                in_a += 1;
            } else if s < b {
                in_b += 1;
            } else {
                in_c += 1;
            }
        }
        for (name, got, want) in [("A", in_a, 50.0), ("B", in_b, 30.0), ("C", in_c, 20.0)] {
            let share = got as f64 * 100.0 / n as f64;
            assert!((share - want).abs() < 1.0, "group {name}: {share:.2}% of accesses, Table 13-2 says {want}%");
        }
    }

    #[test]
    fn cbw_tiny_ranges_stay_in_range_and_keep_three_groups() {
        let mut rng = Xor(99);
        for slots in [1u64, 2, 3, 4, 7] {
            for _ in 0..1000 {
                assert!(pick_dist(&mut rng, slots, Some("cbw")) < slots, "slots={slots}");
            }
        }
        let (a, b) = cbw_zone_bounds(3);
        assert!(a >= 1 && b > a && b < 3, "three slots: A, B and C each get one slot (got a={a}, b={b})");
    }

    #[test]
    fn cbw_offsets_are_aligned_to_the_step() {
        // Offsets are base + slot x step: every one is a multiple of the 4 KiB step, whatever block size the draw picked.
        let size = 1u64 << 30;
        let (base, step, slots) = active_range(size, 64 * 1024, None, None, Some(4096));
        assert_eq!(step, 4096);
        let mut rng = Xor(7);
        for _ in 0..10_000 {
            let off = base + pick_dist(&mut rng, slots, Some("cbw")) * step;
            assert_eq!(off % 4096, 0, "offset {off} is not 4 KiB aligned");
            assert!(off + 64 * 1024 <= size, "offset {off} runs past the end of the target");
        }
    }
}

#[cfg(test)]
mod cbw_engine_tests {
    use super::*;

    /// CBW cells through the real engine on a scratch file (skipped unless MAPIO_TEST_DIR names the test folder): one
    /// 1-second burst at TC2 QD4 (a sweep cell) and one at the pre-conditioning's R/W 0/100. Each runs the whole
    /// 12-line Table 13-1 size mix with the Table 13-2 offsets, and every line must be sent. Any refusal in the
    /// runner's pre-I/O checks fails it here, which the dry runs cannot show.
    #[test]
    fn cbw_cells_run_through_the_engine_with_all_twelve_sizes() {
        let Some(dir) = crate::bench::scratch_dir("mapio-cbw-engine") else { return };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("cbw.tmp");
        let stop = Arc::new(AtomicBool::new(false));
        let traffic = Arc::new(std::sync::Mutex::new(Traffic::default()));
        let size = 64u64 << 20;
        let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: BufPlan::default() };
        let id = prepare(&file, size, &o, 77, &stop, &traffic, &|_| {}).unwrap();
        let o = Opts { flush_timeout_s: None, ident: Some(id), ..o };
        let p = crate::pts::PtsPlan {
            strict: false,
            report_fields: Default::default(),
            test: crate::pts::PtsTest::CompositeBlockSize,
            class: crate::pts::PtsClass::Enterprise,
            qd: None,
            threads: None,
            continue_past_max: false,
            cell_secs: None,
            active_range_gib: None,
            lba_format: None,
            wipc_cap_secs: None,
            wsat_max_hours: None,
            access_bs: None,
            access_read_pct: None,
        };
        let rows = crate::pts::cbw_rows(&p, size, &crate::pts::CBW_MIX, 512);
        let sweep = rows.iter().find(|c| c.spec.threads == 2 && c.spec.qd == 4).expect("TC2 QD4 is in the sweep").spec.clone();
        let mut pre = sweep.clone();
        pre.read_pct = 0;
        for (label, spec) in [("sweep cell TC2 QD4", sweep), ("pre-conditioning R/W 0/100", pre)] {
            let spec = TestSpec { secs: Some(1), ..spec };
            let r = super::super::runner::run_test(&file, size, 1, &spec, &o, 1, &stop, &traffic, None, |_, _, _| {})
                .unwrap_or_else(|e| panic!("{label} must run through the engine: {e}"));
            let lines = r.size_mix.clone().unwrap_or_else(|| panic!("{label}: the row records its size mix"));
            assert_eq!(lines.len(), 12, "{label}: twelve size lines");
            assert!(lines.iter().all(|l| l.ops > 0), "{label}: every size was sent: {lines:?}");
            assert_eq!(r.bs, crate::pts::CBW_MAX_BS, "{label}: the row's block size is the largest line");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// fio's multi-zone `random_distribution=zoned:<access>/<space>:<access>/<space>...` (fio 3.43 HOWTO). JESD219's
/// enterprise workload is `zoned:50/5:30/15:20/80`: 50% of accesses to the first 5% of the space, 30% to the next 15%,
/// 20% to the rest (JC-64.8 presentation, "Enterprise workload" slides).
#[cfg(test)]
mod multi_zone_tests {
    use super::*;

    #[test]
    fn the_jesd219_zones_are_accepted_and_malformed_ones_refused() {
        assert!(check_dist("zoned:50/5:30/15:20/80").is_ok());
        assert!(check_dist("zoned:80/20").is_ok(), "the one-pair form still works");
        for bad in ["zoned:50/5:30/15", "zoned:50/5:30/15:30/80", "zoned:50/5:30/15:20/79", "zoned:50/5:0/15:50/80", "zoned:50/5::50/95", "zoned:50/5:30/x:20/80", "zoned:50/5:30/15:20/80:0/0"] {
            assert!(check_dist(bad).is_err(), "{bad} must be refused (each sum is 100, each part 1 to 99, 2 to 8 zones)");
        }
    }

    #[test]
    fn the_three_zones_get_their_shares_of_the_draws() {
        let slots = 100_000u64;
        let mut rng = Xor(0x2545_F491_4F6C_DD1D);
        let n = 200_000u64;
        let (mut a, mut b, mut c) = (0u64, 0u64, 0u64);
        for _ in 0..n {
            let s = pick_dist(&mut rng, slots, Some("zoned:50/5:30/15:20/80"));
            assert!(s < slots);
            if s < 5_000 { a += 1 } else if s < 20_000 { b += 1 } else { c += 1 }
        }
        let f = |x: u64| x as f64 / n as f64;
        assert!((f(a) - 0.50).abs() < 0.01 && (f(b) - 0.30).abs() < 0.01 && (f(c) - 0.20).abs() < 0.01, "got {} {} {}", f(a), f(b), f(c));
    }

    #[test]
    fn a_tiny_range_still_gives_every_zone_a_slot() {
        let mut rng = Xor(7);
        for _ in 0..1000 {
            assert!(pick_dist(&mut rng, 3, Some("zoned:50/5:30/15:20/80")) < 3);
        }
    }
}

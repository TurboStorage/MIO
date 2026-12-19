//! Sweep driver: one base row run many times while one axis steps, a rate curve, or a
//! latency-target search over queue depth. Each step is an ordinary row: it is validated with the same knob checks
//! before any I/O, runs through the normal pass loop, and is saved with its own window and a `SweepRecord`.
//!
//! The driver is a pure state machine: `first()` returns the first row, and `after()` takes the kept result of the
//! row just run and returns the next row or the end of the sweep. The runner calls it between rows, so a search or a
//! curve decides its next step from what was measured. Tests drive it with canned results (no OS calls).

use super::*;
use std::collections::VecDeque;

/// Queue depth per thread the engine accepts (the same bound `check_knobs` uses for `qd`).
pub const MAX_SWEEP_QD: u32 = super::spec::NVME_QUEUE_MAX_ENTRIES;
/// The axis a range or list sweep changes on the base row.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SweepAxis {
    Qd,
    Threads,
    BlockSize,
}

impl SweepAxis {
    pub fn key(self) -> &'static str {
        match self {
            SweepAxis::Qd => "qd",
            SweepAxis::Threads => "threads",
            SweepAxis::BlockSize => "block_size",
        }
    }
}

fn one_u64() -> u64 {
    1
}
fn default_search_max_qd() -> u32 {
    256
}

/// What a sweep does with its one base row (`BenchConfig::sweep`).
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SweepPlan {
    /// One row per value of `axis` from `from` to `to`, inclusive. `doubling` multiplies by 2; otherwise `step` is added.
    Range {
        axis: SweepAxis,
        from: u64,
        to: u64,
        #[serde(default)]
        doubling: bool,
        #[serde(default = "one_u64")]
        step: u64,
    },
    /// One row per listed value of `axis`, in the order given.
    List { axis: SweepAxis, values: Vec<u64> },
    /// A rate curve (Vdbench `iorate=curve`, Iometer's cycling of rate): first one uncapped row that measures the max
    /// IOPS, then one row per share of that max in `percent`. The curve stops after the first row whose average latency
    /// is over `stop_avg_us` (that row is kept; later shares are not run).
    RateCurve {
        percent: Vec<u32>,
        #[serde(default)]
        stop_avg_us: Option<f64>,
    },
    /// The highest queue depth per thread whose `percentile` latency is at or under `target_us`. Doubles from 1 until a
    /// probe fails, bisects between the last pass and the first failure, then runs one final row at the chosen depth,
    /// which confirms or refutes the outcome. A row that cannot be judged (too few IOs for the percentile, a host-side
    /// limit, tolerated failures) ends the search and the outcome says why. Each row is one measurement window. fio's
    /// `latency_target` has the same goal; its schedule is not documented, so the two are not shown to be the same search.
    LatencySearch {
        target_us: f64,
        percentile: f64,
        #[serde(default = "default_search_max_qd")]
        max_qd: u32,
    },
    /// Fullness sweep: steps across target volume fill percentages (e.g. 0%, 50%, 90%) using byte/op-bounded rows.
    Fullness {
        levels_pct: Vec<u32>,
        /// The most ballast the whole sweep may write, in GiB. Absent (the default) = no byte budget, only the free-space
        /// margin applies. A level that needs
        /// more is refused before any byte is written.
        #[serde(default)]
        max_fill_gib: Option<u64>,
    },
}

/// Written into every row a sweep runs (`TestResult::sweep`).
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct SweepRecord {
    /// The same for every row of one sweep.
    pub id: String,
    /// 1-based place of this row in the sweep.
    pub index: usize,
    /// "step", "max" (the uncapped row of a rate curve), "curve", "probe", "bisect" or "final".
    pub role: String,
    /// The axis this row changed: "qd", "threads", "block_size", "rate_iops", "search_qd".
    pub axis: String,
    /// The value of that axis for this row (IOPS for a rate curve, the cap; 0 for the uncapped max row).
    pub value: u64,
    /// The search's outcome, on the final row of a latency search.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// Fullness sweep rows: the used share the volume had when the row started, in tenths of a percent (read back after the
    /// fill, not the requested level). Absent on every other sweep, and when the volume could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub achieved_permille: Option<u32>,
}

/// What the runner does next: run this row, or the sweep is over (with the reason).
#[derive(Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // boxing the large variant is a design change, left for its own change
pub enum SweepStep {
    Row(TestSpec, SweepRecord),
    Done(String),
}

/// The percentile latency of a kept result, for the percentiles the engine saves (`None` for any other value).
pub fn percentile_us(r: &TestResult, percentile: f64) -> Option<f64> {
    let v = if percentile == 100.0 {
        r.max_us
    } else if percentile == 50.0 {
        r.p50_us
    } else if percentile == 95.0 {
        r.p95_us
    } else if percentile == 99.0 {
        r.p99_us
    } else if percentile == 99.9 {
        r.p999_us
    } else if percentile == 99.99 {
        r.p9999_us
    } else if percentile == 99.999 {
        r.p99999_us
    } else if percentile == 99.9999 {
        r.p999999_us
    } else {
        return None;
    };
    Some(v)
}

/// Expands a range into its values: no row limit, every value at least 1, `to >= from`.
pub fn range_values(from: u64, to: u64, doubling: bool, step: u64) -> Result<Vec<u64>, String> {
    if from == 0 {
        return Err("the sweep starts at 0; a sweep value must be at least 1".into());
    }
    if to < from {
        return Err(format!("the sweep ends at {to}, below its start {from}"));
    }
    let mut out = Vec::new();
    let mut v = from;
    loop {
        if v > to {
            break;
        }
        out.push(v);
        v = if doubling {
            match v.checked_mul(2) {
                Some(n) => n,
                None => break,
            }
        } else {
            if step == 0 {
                return Err("a linear sweep needs a step of at least 1".into());
            }
            match v.checked_add(step) {
                Some(n) => n,
                None => break,
            }
        };
    }
    if out.is_empty() {
        return Err("the sweep range has no values".into());
    }
    Ok(out)
}

/// Checks one value of a sweep axis against the engine's bounds (the same bounds the row checks use).
pub fn check_axis_value(axis: SweepAxis, value: u64) -> Result<(), String> {
    match axis {
        SweepAxis::Qd if value == 0 || value > u64::from(MAX_SWEEP_QD) => {
            Err(format!("queue depth {value} is outside 1 to {MAX_SWEEP_QD}"))
        }
        SweepAxis::Threads if value == 0 => {
            Err("thread count 0 is outside 1 and up (threads have no upper limit)".to_string())
        }
        SweepAxis::Threads if value > u64::from(u32::MAX) => {
            Err(format!("thread count {value} is above {}: the thread count is a 32-bit field", u32::MAX))
        }
        SweepAxis::BlockSize if value == 0 || !value.is_multiple_of(4096) => {
            Err(format!("block size {value} bytes must be a positive multiple of 4096"))
        }
        _ => Ok(()),
    }
}

/// Checks a whole plan before any row runs: the values, the curve shares, the search target and percentile.
pub fn check_sweep_plan(plan: &SweepPlan) -> Result<(), String> {
    match plan {
        SweepPlan::Range { axis, from, to, doubling, step } => {
            let values = range_values(*from, *to, *doubling, *step)?;
            for v in values {
                check_axis_value(*axis, v)?;
            }
            Ok(())
        }
        SweepPlan::List { axis, values } => {
            if values.is_empty() {
                return Err("the sweep list is empty".into());
            }
            values.iter().try_for_each(|v| check_axis_value(*axis, *v))
        }
        SweepPlan::RateCurve { percent, stop_avg_us } => {
            if percent.is_empty() {
                return Err("a rate curve needs at least one share".into());
            }
            if let Some(p) = percent.iter().find(|p| **p == 0 || **p > 100) {
                return Err(format!("rate share {p}% is outside 1 to 100"));
            }
            if let Some(s) = stop_avg_us {
                if !s.is_finite() || *s <= 0.0 {
                    return Err("the curve's stop latency must be a positive number of microseconds".into());
                }
            }
            Ok(())
        }
        SweepPlan::LatencySearch { target_us, percentile, max_qd } => {
            if !target_us.is_finite() || *target_us <= 0.0 {
                return Err("the latency target must be a positive number of microseconds".into());
            }
            if percent_name(*percentile).is_none() {
                return Err(format!("percentile {percentile} is not one the engine saves; use 50, 95, 99, 99.9, 99.99, 99.999, 99.9999 or 100"));
            }
            if *max_qd == 0 || *max_qd > MAX_SWEEP_QD {
                return Err(format!("the search's maximum queue depth {max_qd} is outside 1 to {MAX_SWEEP_QD}"));
            }
            Ok(())
        }
        SweepPlan::Fullness { levels_pct, .. } => {
            if levels_pct.is_empty() {
                return Err("a fullness sweep needs at least one level".into());
            }
            // The free-space margin decides how full is too full (filler::free_margin); here only a percent is checked.
            if let Some(p) = levels_pct.iter().find(|p| **p > 100) {
                return Err(format!("fullness level {p}% is above 100%"));
            }
            Ok(())
        }
    }
}

fn percent_name(p: f64) -> Option<&'static str> {
    [(50.0, "p50"), (95.0, "p95"), (99.0, "p99"), (99.9, "p99.9"), (99.99, "p99.99"), (99.999, "p99.999"), (99.9999, "p99.9999"), (100.0, "max")]
        .iter()
        .find(|(v, _)| *v == p)
        .map(|(_, n)| *n)
}

/// The name a result uses for a percentile (the same names `too_few_ios` carries).
fn percent_label(p: f64) -> String {
    percent_name(p).map(str::to_string).unwrap_or_else(|| format!("p{p}"))
}

/// One row of a latency search, judged against its target. `Unmeasured` is a row that cannot say pass or fail.
#[derive(Debug, PartialEq)]
enum Judged {
    Meets(f64),
    Misses(f64),
    Unmeasured(String),
}

/// Judges a row: a row with tolerated failures, too few IOs for its percentile, or a host-side limit cannot say pass
/// or fail (the search ends there and says why); otherwise its percentile is at or under the target or it is not.
fn judge(r: &TestResult, percentile: f64, target_us: f64) -> Judged {
    let pct = percent_label(percentile);
    if r.errors_tolerated > 0 {
        return Judged::Unmeasured(format!("{} failed requests were tolerated in this row", r.errors_tolerated));
    }
    if r.too_few_ios.contains(&pct) {
        return Judged::Unmeasured(format!("too few IOs for {pct} in this row; it needs a longer window"));
    }
    if r.flags.iter().any(|f| f == FLAG_HOST_LIMITED || f == FLAG_WORKER_HOST_LIMITED) {
        return Judged::Unmeasured("the host, not the drive, limited this row".into());
    }
    match percentile_us(r, percentile) {
        Some(v) if v.is_finite() && v <= target_us => Judged::Meets(v),
        Some(v) if v.is_finite() => Judged::Misses(v),
        _ => Judged::Unmeasured(format!("{pct} was not saved for this row")),
    }
}

/// The base row with one axis value applied: the row name says which value it ran.
fn step_row(base: &TestSpec, axis: SweepAxis, value: u64) -> TestSpec {
    let mut t = base.clone();
    match axis {
        SweepAxis::Qd => t.qd = value as u32,
        SweepAxis::Threads => t.threads = value as u32,
        SweepAxis::BlockSize => t.bs = value,
    }
    t.name = format!("{} {}={}", base.name, axis.key(), value);
    t.latency_target_us = None;
    t
}

/// Representative rows of a plan, for the checks that must pass before the first row runs (`runner::sweep_plan_refusal`).
/// Range and list: every value. Rate curve: the base row and a capped share (the share sets the rate, nothing else).
/// Latency search: queue depths 1 and 2 (the depth-1 rules and the rules for more than one) and the maximum (the
/// buffers grow with depth, so the largest depth the search can reach is the one that can break it).
pub fn planned_rows(base: &TestSpec, plan: &SweepPlan) -> Vec<TestSpec> {
    match plan {
        SweepPlan::Range { axis, from, to, doubling, step } => match range_values(*from, *to, *doubling, *step) {
            Ok(values) => values.into_iter().map(|v| step_row(base, *axis, v)).collect(),
            Err(_) => Vec::new(),
        },
        SweepPlan::List { axis, values } => values.iter().map(|v| step_row(base, *axis, *v)).collect(),
        SweepPlan::RateCurve { .. } => {
            let mut capped = base.clone();
            capped.rate_iops = Some(1);
            capped.rate_mbps = None;
            vec![base.clone(), capped]
        }
        SweepPlan::LatencySearch { max_qd, .. } => {
            let mut depths = vec![1u32];
            if *max_qd >= 2 {
                depths.push(2);
            }
            if *max_qd > 2 {
                depths.push(*max_qd);
            }
            depths
                .into_iter()
                .map(|qd| {
                    let mut t = base.clone();
                    t.qd = qd;
                    t.latency_target_us = None;
                    t
                })
                .collect()
        }
        SweepPlan::Fullness { levels_pct, .. } => levels_pct
            .iter()
            .map(|pct| {
                let mut t = base.clone();
                t.name = format!("{} ({pct}% full)", base.name);
                t
            })
            .collect(),
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Search {
    Probe(u32),
    Bisect(u32),
    Final(u32),
    Over,
}

/// Runs one sweep. Create it with `new` (which checks the plan), then call `first` and `after` until `Done`.
pub struct SweepDriver {
    id: String,
    base: TestSpec,
    plan: SweepPlan,
    /// Rows already returned to the runner.
    issued: usize,
    /// List and range rows still to run, in order.
    queue: VecDeque<(String, SweepAxis, u64)>,
    /// Rate curve: the measured max IOPS, once the uncapped row is kept; the next share to run.
    max_iops: Option<f64>,
    curve_next: usize,
    /// Latency search: where the search is, and the last passing and failing queue depths.
    search: Search,
    best: Option<u32>,
    fail_at: Option<u32>,
    /// The outcome text, set when the sweep ends.
    pub outcome: Option<String>,
}

impl SweepDriver {
    pub fn new(id: String, base: TestSpec, plan: SweepPlan) -> Result<Self, String> {
        check_sweep_plan(&plan)?;
        // The curve's max row is uncapped by definition and its shares are caps it sets itself: a base cap would make
        // the max row a capped run, so the percentages would be shares of the cap. Refused before any row.
        if matches!(plan, SweepPlan::RateCurve { .. }) && (base.rate_iops.is_some() || base.rate_mbps.is_some()) {
            return Err("a rate curve sets its own rate on every row, so the base row must not carry a rate; clear its IOPS or MB/s cap".into());
        }
        let mut queue = VecDeque::new();
        match &plan {
            SweepPlan::Range { axis, from, to, doubling, step } => {
                for v in range_values(*from, *to, *doubling, *step)? {
                    queue.push_back(("step".to_string(), *axis, v));
                }
            }
            SweepPlan::List { axis, values } => {
                for v in values {
                    queue.push_back(("step".to_string(), *axis, *v));
                }
            }
            _ => {}
        }
        let search = match &plan {
            SweepPlan::LatencySearch { .. } => Search::Probe(1),
            _ => Search::Over,
        };
        Ok(Self { id, base, plan, issued: 0, queue, max_iops: None, curve_next: 0, search, best: None, fail_at: None, outcome: None })
    }

    fn record(&self, role: &str, axis: &str, value: u64, outcome: Option<String>) -> SweepRecord {
        SweepRecord { id: self.id.clone(), index: self.issued, role: role.into(), axis: axis.into(), value, outcome, achieved_permille: None }
    }

    fn issue(&mut self, t: TestSpec, role: &str, axis: &str, value: u64) -> SweepStep {
        self.issued += 1;
        let rec = self.record(role, axis, value, None);
        SweepStep::Row(t, rec)
    }

    fn finish(&mut self, msg: String) -> SweepStep {
        self.outcome = Some(msg.clone());
        SweepStep::Done(msg)
    }

    /// The first row of the sweep (or the end, when there is nothing to run).
    pub fn first(&mut self) -> SweepStep {
        match self.plan.clone() {
            SweepPlan::RateCurve { .. } => {
                let t = self.base.clone();
                self.issue(t, "max", "rate_iops", 0)
            }
            SweepPlan::LatencySearch { .. } => {
                let qd = 1u32;
                let mut t = self.base.clone();
                t.qd = qd;
                t.latency_target_us = None;
                t.name = format!("{} search qd={qd}", self.base.name);
                self.issue(t, "probe", "search_qd", u64::from(qd))
            }
            SweepPlan::Range { .. } | SweepPlan::List { .. } => self.next_list(),
            SweepPlan::Fullness { levels_pct, .. } => {
                if let Some(&pct) = levels_pct.first() {
                    let mut t = self.base.clone();
                    t.name = format!("{} ({pct}% full)", self.base.name);
                    self.issue(t, "fullness", "fullness_pct", u64::from(pct))
                } else {
                    self.finish("completed 0 rows".into())
                }
            }
        }
    }

    fn next_list(&mut self) -> SweepStep {
        match self.queue.pop_front() {
            Some((role, axis, v)) => {
                let t = step_row(&self.base, axis, v);
                self.issue(t, &role, axis.key(), v)
            }
            None => {
                let n = self.issued;
                self.finish(format!("completed {n} rows"))
            }
        }
    }

    /// Takes the kept result of the row just run and returns what comes next.
    pub fn after(&mut self, r: &TestResult) -> SweepStep {
        match self.plan.clone() {
            SweepPlan::Range { .. } | SweepPlan::List { .. } => self.next_list(),
            SweepPlan::RateCurve { percent, stop_avg_us } => self.after_curve(r, &percent, stop_avg_us),
            SweepPlan::LatencySearch { target_us, percentile, max_qd } => self.after_search(r, target_us, percentile, max_qd),
            SweepPlan::Fullness { levels_pct, .. } => {
                let next_idx = self.issued;
                if let Some(&pct) = levels_pct.get(next_idx) {
                    let mut t = self.base.clone();
                    t.name = format!("{} ({pct}% full)", self.base.name);
                    self.issue(t, "fullness", "fullness_pct", u64::from(pct))
                } else {
                    self.finish(format!("completed {next_idx} fullness levels"))
                }
            }
        }
    }

    fn after_curve(&mut self, r: &TestResult, percent: &[u32], stop_avg_us: Option<f64>) -> SweepStep {
        if self.max_iops.is_none() {
            if !(r.iops.is_finite() && r.iops >= 1.0) {
                return self.finish("the uncapped row measured no IOPS, so no rate curve was run".into());
            }
            self.max_iops = Some(r.iops);
        } else if let Some(stop) = stop_avg_us {
            if r.lat_avg_us > stop {
                let n = self.curve_next;
                return self.finish(format!("stopped after {n} share{} at average latency {:.1} us, over the {stop} us stop", if n == 1 { "" } else { "s" }, r.lat_avg_us));
            }
        }
        let Some(&pct) = percent.get(self.curve_next) else {
            let n = self.curve_next;
            return self.finish(format!("curve completed {n} share{}", if n == 1 { "" } else { "s" }));
        };
        self.curve_next += 1;
        let max = self.max_iops.unwrap_or(0.0);
        let cap = ((max * f64::from(pct) / 100.0).round() as u64).max(1);
        let mut t = self.base.clone();
        t.rate_iops = Some(cap);
        t.rate_mbps = None;
        t.name = format!("{} curve {pct}%", self.base.name);
        t.latency_target_us = None;
        self.issue(t, "curve", "rate_iops", cap)
    }

    fn after_search(&mut self, r: &TestResult, target_us: f64, percentile: f64, max_qd: u32) -> SweepStep {
        let qd_run = match self.search {
            Search::Probe(q) | Search::Bisect(q) | Search::Final(q) => q,
            Search::Over => return self.finish("search already finished".into()),
        };
        let judged = judge(r, percentile, target_us);
        let pct = percent_label(percentile);
        if let Search::Final(_) = self.search {
            // The final run is judged like any row, and the outcome is built from what it measured.
            self.search = Search::Over;
            let chosen = self.best.unwrap_or(qd_run);
            let msg = match judged {
                Judged::Meets(v) => format!("highest queue depth with {pct} at or under {target_us} us: {chosen} (confirmed by its final run at {v:.1} us)"),
                Judged::Misses(v) => format!("not confirmed: the final run at queue depth {qd_run} measured {pct} {v:.1} us, over the {target_us} us target; no depth is chosen"),
                Judged::Unmeasured(why) => format!("not confirmed: the final run at queue depth {qd_run} could not be judged ({why}); no depth is chosen"),
            };
            return self.finish(msg);
        }
        let ok = matches!(judged, Judged::Meets(_));
        match judged {
            Judged::Meets(_) => self.best = Some(self.best.map_or(qd_run, |b| b.max(qd_run))),
            Judged::Misses(_) => self.fail_at = Some(self.fail_at.map_or(qd_run, |f| f.min(qd_run))),
            Judged::Unmeasured(why) => {
                // A row that cannot say pass or fail ends the search: nothing after it is claimed.
                self.search = Search::Over;
                let msg = match self.best {
                    Some(b) => format!("search stopped at queue depth {qd_run}: {why}. The highest depth measured under {target_us} us so far is {b}; it is not confirmed"),
                    None => format!("search stopped at queue depth {qd_run}: {why}; nothing was chosen"),
                };
                return self.finish(msg);
            }
        }
        let next = match self.search {
            Search::Probe(q) if ok && q < max_qd => Search::Probe((q * 2).min(max_qd)),
            Search::Probe(_) if ok => Search::Final(self.best.unwrap_or(max_qd)),
            Search::Probe(_) => match self.best {
                None => {
                    self.search = Search::Over;
                    return self.finish(format!("no queue depth meets {pct} at or under {target_us} us (queue depth 1 is over it); nothing was chosen"));
                }
                Some(lo) => self.bisect_or_final(lo, self.fail_at.unwrap_or(lo + 1)),
            },
            Search::Bisect(_) => {
                let lo = self.best.unwrap_or(1);
                let hi = self.fail_at.unwrap_or(lo + 1);
                self.bisect_or_final(lo, hi)
            }
            _ => unreachable!("final is handled above"),
        };
        self.search = next;
        let (role, qd) = match next {
            Search::Probe(q) => ("probe", q),
            Search::Bisect(q) => ("bisect", q),
            Search::Final(q) => ("final", q),
            Search::Over => unreachable!(),
        };
        let mut t = self.base.clone();
        t.qd = qd;
        t.latency_target_us = None;
        t.name = format!("{} search qd={qd}", self.base.name);
        // The outcome is not set here: it is written when the search ends, from what the final run measured.
        self.issue(t, role, "search_qd", u64::from(qd))
    }

    /// Next search state between `lo` (last pass, or 0 for none) and `hi` (first fail): bisect while they are apart.
    fn bisect_or_final(&self, lo: u32, hi: u32) -> Search {
        if hi <= lo + 1 {
            Search::Final(lo)
        } else {
            Search::Bisect(lo + (hi - lo) / 2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> TestSpec {
        TestSpec { name: "4K read".into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, ..Default::default() }
    }

    fn res(iops: f64, avg: f64, p: f64) -> TestResult {
        TestResult { iops, lat_avg_us: avg, p99_us: p, p50_us: p, p95_us: p, p999_us: p, p9999_us: p, p99999_us: p, p999999_us: p, max_us: p, ..Default::default() }
    }

    fn drain(d: &mut SweepDriver, lat_of_qd: impl Fn(u32) -> f64) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let mut step = d.first();
        while let SweepStep::Row(t, rec) = step {
            out.push((t.qd, rec.role.clone()));
            let l = lat_of_qd(t.qd);
            step = d.after(&res(1000.0, l, l));
        }
        out
    }

    #[test]
    fn doubling_range_one_to_256_is_nine_rows() {
        let v = range_values(1, 256, true, 1).unwrap();
        assert_eq!(v, vec![1, 2, 4, 8, 16, 32, 64, 128, 256]);
    }

    #[test]
    fn linear_range_and_list_keep_their_order_and_bounds() {
        assert_eq!(range_values(2, 10, false, 4).unwrap(), vec![2, 6, 10]);
        assert!(range_values(0, 4, true, 1).is_err());
        assert!(range_values(8, 4, true, 1).is_err());
        assert!(range_values(1, 100, false, 0).is_err());
        // No row limit: a 1000-row linear range expands whole, in order.
        let long = range_values(1, 1000, false, 1).unwrap();
        assert_eq!((long.len(), long.first(), long.last()), (1000, Some(&1), Some(&1000)));
        assert!(range_values(1, 1000, false, 0).is_err(), "a linear step of 0 is invalid input");
    }

    #[test]
    fn axis_values_are_checked_before_any_io() {
        // Real limits: queue depth is 1 to the NVMe per-queue maximum (65536); a value of 0 is invalid input for each axis;
        // a block size is a positive multiple of 4096 (its format rule). Threads and block size have no upper limit.
        assert!(check_axis_value(SweepAxis::Qd, 0).is_err());
        assert!(check_axis_value(SweepAxis::Qd, 4097).is_ok(), "no 4096 queue-depth ceiling");
        assert!(check_axis_value(SweepAxis::Qd, 65_536).is_ok(), "65536 is the NVMe per-queue maximum");
        assert!(check_axis_value(SweepAxis::Qd, 65_537).is_err(), "above the NVMe per-queue maximum");
        assert!(check_axis_value(SweepAxis::Threads, 0).is_err());
        assert!(check_axis_value(SweepAxis::Threads, 257).is_ok(), "no 256-thread ceiling");
        assert!(check_axis_value(SweepAxis::Threads, u64::from(u32::MAX)).is_ok(), "the 32-bit field's largest value is taken");
        assert!(check_axis_value(SweepAxis::Threads, u64::from(u32::MAX) + 1).is_err(), "above the field width is refused, never truncated");
        assert!(check_axis_value(SweepAxis::BlockSize, 4100).is_err(), "not a multiple of 4096");
        assert!(check_axis_value(SweepAxis::BlockSize, 512 << 20).is_ok(), "no 256 MiB block ceiling");
        assert!(check_axis_value(SweepAxis::BlockSize, 1 << 20).is_ok());
        let bad_qd = SweepPlan::List { axis: SweepAxis::Qd, values: vec![1, 65_537] };
        assert!(check_sweep_plan(&bad_qd).is_err(), "a list with one queue depth past the maximum is refused whole");
        let threads = SweepPlan::List { axis: SweepAxis::Threads, values: vec![1, 300] };
        assert!(check_sweep_plan(&threads).is_ok(), "300 threads is accepted");
    }

    #[test]
    fn a_qd_sweep_runs_each_step_as_a_row_with_its_record() {
        let plan = SweepPlan::Range { axis: SweepAxis::Qd, from: 1, to: 256, doubling: true, step: 1 };
        let mut d = SweepDriver::new("sw-test".into(), base(), plan).unwrap();
        let rows = drain(&mut d, |_| 10.0);
        assert_eq!(rows.len(), 9, "1..256 doubling is nine rows");
        assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), vec![1, 2, 4, 8, 16, 32, 64, 128, 256]);
        assert!(d.outcome.as_deref().unwrap().starts_with("completed 9 rows"));
    }

    #[test]
    fn a_step_row_keeps_the_base_row_and_names_the_value() {
        let plan = SweepPlan::List { axis: SweepAxis::BlockSize, values: vec![8192] };
        let mut d = SweepDriver::new("sw".into(), base(), plan).unwrap();
        match d.first() {
            SweepStep::Row(t, rec) => {
                assert_eq!(t.bs, 8192);
                assert_eq!(t.qd, 1);
                assert_eq!(t.name, "4K read block_size=8192");
                assert_eq!(rec.axis, "block_size");
                assert_eq!(rec.value, 8192);
                assert_eq!(rec.index, 1);
                assert_eq!(rec.id, "sw");
            }
            other => panic!("expected a row, got {other:?}"),
        }
    }

    #[test]
    fn a_curve_stops_at_the_first_row_over_the_stop_latency() {
        let plan = SweepPlan::RateCurve { percent: vec![10, 50, 70, 80, 90, 100], stop_avg_us: Some(100.0) };
        let mut d = SweepDriver::new("c".into(), base(), plan).unwrap();
        let mut step = d.first();
        let mut rates = Vec::new();
        // Max row: 1000 IOPS. Curve rows: latencies 10, 20, 300 (over the stop), then no further rows.
        let lats = [10.0, 10.0, 20.0, 300.0];
        let mut k = 0;
        loop {
            match step {
                SweepStep::Row(t, _) => {
                    rates.push(t.rate_iops.unwrap_or(0));
                    let r = if k == 0 { res(1000.0, 5.0, 5.0) } else { res(1000.0, lats[k], lats[k]) };
                    k += 1;
                    step = d.after(&r);
                }
                SweepStep::Done(msg) => {
                    assert!(msg.starts_with("stopped after 3 shares"), "{msg}");
                    break;
                }
            }
        }
        assert_eq!(rates, vec![0, 100, 500, 700], "the max row is uncapped, then 10, 50 and 70 percent of 1000 IOPS");
    }

    #[test]
    fn a_curve_without_a_stop_runs_every_share() {
        let plan = SweepPlan::RateCurve { percent: vec![50, 100], stop_avg_us: None };
        let mut d = SweepDriver::new("c".into(), base(), plan).unwrap();
        let rows = {
            let mut n = 0;
            let mut step = d.first();
            while let SweepStep::Row(_, rec) = step {
                n += 1;
                assert!(rec.role == "max" || rec.role == "curve");
                step = d.after(&res(200.0, 999.0, 999.0));
            }
            n
        };
        assert_eq!(rows, 3, "the max row and the two shares");
    }

    #[test]
    fn a_rate_curve_refuses_a_base_row_that_already_has_a_rate() {
        // The max row is uncapped by definition; a base cap would make it a capped run and the curve a share of the cap.
        let plan = SweepPlan::RateCurve { percent: vec![50], stop_avg_us: None };
        let capped = TestSpec { rate_iops: Some(5000), ..base() };
        let e = SweepDriver::new("c".into(), capped, plan.clone()).err().expect("refused before any row");
        assert!(e.contains("rate"), "{e}");
        let mbps = TestSpec { rate_mbps: Some(100.0), ..base() };
        assert!(SweepDriver::new("c".into(), mbps, plan.clone()).is_err());
        assert!(SweepDriver::new("c".into(), base(), plan).is_ok());
    }

    #[test]
    fn a_latency_search_finds_the_highest_depth_under_the_target() {
        // Latency is 10 us per queue depth: target 400 us, so 40 is the highest depth that passes.
        let plan = SweepPlan::LatencySearch { target_us: 400.0, percentile: 99.0, max_qd: 256 };
        let mut d = SweepDriver::new("s".into(), base(), plan).unwrap();
        let rows = drain(&mut d, |qd| f64::from(qd) * 10.0);
        let qds: Vec<u32> = rows.iter().map(|r| r.0).collect();
        assert_eq!(qds, vec![1, 2, 4, 8, 16, 32, 64, 48, 40, 44, 42, 41, 40], "doubling, bisection, then the final run at 40");
        assert_eq!(rows.last().unwrap().1, "final");
        assert!(d.outcome.as_deref().unwrap().contains(": 40 (confirmed by its final run"), "{:?}", d.outcome);
    }

    #[test]
    fn a_search_whose_depth_one_fails_chooses_nothing() {
        let plan = SweepPlan::LatencySearch { target_us: 5.0, percentile: 99.0, max_qd: 256 };
        let mut d = SweepDriver::new("s".into(), base(), plan).unwrap();
        let rows = drain(&mut d, |qd| f64::from(qd) * 10.0);
        assert_eq!(rows, vec![(1, "probe".to_string())], "no final row when even depth 1 is over the target");
        assert!(d.outcome.as_deref().unwrap().contains("nothing was chosen"));
    }

    #[test]
    fn a_search_that_passes_to_the_maximum_ends_at_the_maximum() {
        let plan = SweepPlan::LatencySearch { target_us: 1e9, percentile: 100.0, max_qd: 8 };
        let mut d = SweepDriver::new("s".into(), base(), plan).unwrap();
        let rows = drain(&mut d, |_| 1.0);
        assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), vec![1, 2, 4, 8, 8]);
    }

    /// Runs a search over canned rows: `judge_row` builds each row's result from its queue depth and role.
    fn run_search(target: f64, percentile: f64, judge_row: impl Fn(u32, &str) -> TestResult) -> (Vec<(u32, String)>, String) {
        let plan = SweepPlan::LatencySearch { target_us: target, percentile, max_qd: 256 };
        let mut d = SweepDriver::new("s".into(), base(), plan).unwrap();
        let mut out = Vec::new();
        let mut step = d.first();
        while let SweepStep::Row(t, rec) = step {
            out.push((t.qd, rec.role.clone()));
            step = d.after(&judge_row(t.qd, &rec.role));
        }
        (out, d.outcome.clone().unwrap_or_default())
    }

    #[test]
    fn a_row_with_too_few_ios_for_the_percentile_is_not_a_pass_or_a_miss() {
        // Depth 8 has too few IOs for p99.999 to be a tail: the search stops there and says why, it does not pick on noise.
        let (rows, outcome) = run_search(400.0, 99.999, |qd, _| {
            let l = f64::from(qd) * 10.0;
            TestResult { too_few_ios: if qd == 8 { vec!["p99.999".into()] } else { vec![] }, ..res(1000.0, l, l) }
        });
        assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), vec![1, 2, 4, 8], "no row after the unmeasurable one");
        assert!(outcome.contains("too few IOs") && outcome.contains("p99.999"), "{outcome}");
        assert!(!outcome.contains("highest queue depth with p99.999 at or under 400 us: 4 (confirmed"), "{outcome}");
    }

    #[test]
    fn a_host_limited_row_is_not_a_pass_for_the_search() {
        let (rows, outcome) = run_search(400.0, 99.0, |qd, _| {
            let l = f64::from(qd) * 10.0;
            TestResult { flags: if qd == 16 { vec!["host_limited".into()] } else { vec![] }, ..res(1000.0, l, l) }
        });
        assert_eq!(rows.last().unwrap().0, 16, "the host-limited row ends the search");
        assert!(outcome.contains("host") && outcome.contains("16"), "{outcome}");
    }

    #[test]
    fn a_row_with_tolerated_failures_is_not_judged_for_the_search() {
        let (_rows, outcome) = run_search(400.0, 99.0, |qd, _| {
            let l = f64::from(qd) * 10.0;
            TestResult { errors_tolerated: if qd == 4 { 1 } else { 0 }, ..res(1000.0, l, l) }
        });
        assert!(outcome.contains("tolerated") && outcome.contains("queue depth 4"), "{outcome}");
    }

    #[test]
    fn a_final_row_that_misses_the_target_is_not_confirmed() {
        // The search passes at 40 in its probes, but the final run at 40 measures 450 us against a 400 us target.
        let (rows, outcome) = run_search(400.0, 99.0, |qd, role| {
            let l = if role == "final" { 450.0 } else { f64::from(qd) * 10.0 };
            res(1000.0, l, l)
        });
        assert_eq!(rows.last().unwrap().1, "final");
        assert!(outcome.starts_with("not confirmed"), "{outcome}");
        assert!(outcome.contains("450") && outcome.contains("400"), "{outcome}");
        assert!(!outcome.starts_with("highest queue depth"), "{outcome}");
    }

    #[test]
    fn search_plans_are_refused_before_any_row() {
        assert!(check_sweep_plan(&SweepPlan::LatencySearch { target_us: 0.0, percentile: 99.0, max_qd: 8 }).is_err());
        assert!(check_sweep_plan(&SweepPlan::LatencySearch { target_us: 10.0, percentile: 42.0, max_qd: 8 }).is_err());
        assert!(check_sweep_plan(&SweepPlan::LatencySearch { target_us: 10.0, percentile: 99.0, max_qd: 0 }).is_err());
        assert!(check_sweep_plan(&SweepPlan::RateCurve { percent: vec![0], stop_avg_us: None }).is_err());
        assert!(check_sweep_plan(&SweepPlan::RateCurve { percent: vec![50], stop_avg_us: Some(-1.0) }).is_err());
        assert!(check_sweep_plan(&SweepPlan::Fullness { levels_pct: vec![0, 50, 90], max_fill_gib: None }).is_ok());
        assert!(check_sweep_plan(&SweepPlan::Fullness { levels_pct: vec![0, 99], max_fill_gib: None }).is_ok(), "the free-space margin, not a percent cap, decides");
        assert!(check_sweep_plan(&SweepPlan::Fullness { levels_pct: vec![0, 101], max_fill_gib: None }).is_err());
    }

    #[test]
    fn a_sweep_runs_every_listed_row_with_no_row_limit() {
        // 100 listed queue depths (past the old 64-row limit): every one runs, in order, and the outcome names all 100.
        let plan = SweepPlan::List { axis: SweepAxis::Qd, values: (1..=100).collect() };
        let mut d = SweepDriver::new("b".into(), base(), plan).unwrap();
        let rows = drain(&mut d, |_| 1.0);
        assert_eq!(rows.len(), 100);
        assert_eq!(rows.last().map(|r| r.0), Some(100));
        assert!(d.outcome.as_deref().unwrap_or("").starts_with("completed 100 rows"), "{:?}", d.outcome);
    }
}

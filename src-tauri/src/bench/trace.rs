//! I/O trace record and replay .
//!
//! This file is the OS-independent part: the trace model, the readers (fio iolog v2 and v3, Linux blkparse text),
//! the writer (fio iolog v3, so a recorded trace replays in fio too), the busy-time math that every row reports, and
//! the replay schedule (original timing, scaled, with idle compression). The engine feeds it from both OSes. Traces are
//! read and recordings written as streams (`TraceStream`, `ReplayCursor`, `RecordSink`), so memory stays flat for any
//! trace length and a replay or recording has no size or duration limit of its own. Only `open_trace_file` touches the
//! file system; the other tests here are pure and run the same on Windows and Linux.
//!
//! Busy time follows PCMark 10 (docs/engine-study/tools/pcmark-3dmark-storage.md, p.111-112): busy time is the length
//! of the union of the intervals during which at least one I/O was in flight. Bandwidth is bytes divided by that busy
//! time. Average access time is the mean of the per-request latencies, reported for every row.

use serde::{Deserialize, Serialize};
use std::sync::Mutex;

/// Direction of one traced data operation. Trim, sync and file open/close records are counted as skipped, not replayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TraceDir {
    Read,
    Write,
}

/// One data operation: when it was issued (ns from the start of the trace), direction, byte offset and length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceOp {
    pub t_ns: u64,
    pub dir: TraceDir,
    pub offset: u64,
    pub len: u64,
}

/// A parsed trace. `timed` is false for formats with no timestamps (fio iolog v2): such a trace replays back to back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Trace {
    pub format: String,
    pub timed: bool,
    pub ops: Vec<TraceOp>,
    /// Records that are not data operations (trim, sync, wait, file add/open/close, discards, flushes).
    pub skipped: u64,
}

impl Trace {
    pub fn reads(&self) -> u64 {
        self.ops.iter().filter(|o| o.dir == TraceDir::Read).count() as u64
    }
    pub fn writes(&self) -> u64 {
        self.ops.iter().filter(|o| o.dir == TraceDir::Write).count() as u64
    }
    pub fn bytes(&self) -> u64 {
        self.ops.iter().map(|o| o.len).sum()
    }
    /// Distinct request lengths in the trace, sorted. A replay needs exactly one.
    pub fn lengths(&self) -> Vec<u64> {
        let mut v: Vec<u64> = self.ops.iter().map(|o| o.len).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

/// Parses a decimal seconds field such as `12.000000123` into nanoseconds without floating-point error.
fn secs_to_ns(s: &str) -> Option<u64> {
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s, ""),
    };
    if frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let w: u64 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
    let mut f: u64 = if frac.is_empty() { 0 } else { frac.parse().ok()? };
    f *= 10u64.pow((9 - frac.len()) as u32);
    w.checked_mul(1_000_000_000)?.checked_add(f)
}

/// The longest line a trace may have, in bytes. Trace records are short text; a longer line is refused rather than
/// read into memory (a file with no line breaks would otherwise be read whole).
pub const MAX_TRACE_LINE: usize = 4096;

/// Which grammar a trace stream reads, with the state that grammar carries from line to line.
enum Grammar {
    /// fio iolog v2 or v3; `last_t` is the last v3 stamp seen (ns).
    Fio { version: u8, last_t: u64 },
    /// blkparse text; `base` is the first queue event's time (ns), which becomes time 0.
    Blk { base: Option<u64> },
    /// Windows ETW DiskIo CSV (`mapio etw iolog v1` header); `base` is the first DiskIo event's time (ns).
    Etw { base: Option<u64> },
}

/// A trace read one record at a time from any `BufRead`, so a trace of any size is read with flat memory: one line
/// buffer of at most `MAX_TRACE_LINE` bytes, nothing kept per record. Lines are counted from 1 for messages.
pub struct TraceStream<R> {
    r: R,
    g: Grammar,
    line_no: usize,
    buf: Vec<u8>,
    /// The first line of a blkparse stream, read to tell the formats apart, is still to be parsed.
    pending: bool,
    pub format: String,
    pub timed: bool,
    pub skipped: u64,
    pub ops_read: u64,
}

impl<R: std::io::BufRead> TraceStream<R> {
    /// Reads the next line into `buf` (line break removed). False at the end of the input.
    fn read_line(&mut self) -> Result<bool, String> {
        use std::io::{BufRead as _, Read as _};
        self.buf.clear();
        self.line_no += 1;
        let at = self.line_no;
        let n = (&mut self.r).take(MAX_TRACE_LINE as u64 + 1).read_until(b'\n', &mut self.buf).map_err(|e| format!("Line {at}: the trace cannot be read: {e}"))?;
        if n == 0 {
            return Ok(false);
        }
        if self.buf.last() == Some(&b'\n') {
            self.buf.pop();
            if self.buf.last() == Some(&b'\r') {
                self.buf.pop();
            }
        } else if self.buf.len() > MAX_TRACE_LINE {
            return Err(format!("Line {at} is longer than {MAX_TRACE_LINE} bytes; a trace record is one short line of text."));
        }
        Ok(true)
    }

    fn line_text(&self) -> Result<&str, String> {
        std::str::from_utf8(&self.buf).map_err(|_| format!("Line {}: not text (UTF-8).", self.line_no))
    }

    /// An fio iolog stream: the first non-empty line must be the `fio version 2|3 iolog` header.
    pub fn fio(r: R) -> Result<Self, String> {
        let mut s = TraceStream { r, g: Grammar::Fio { version: 0, last_t: 0 }, line_no: 0, buf: Vec::new(), pending: false, format: String::new(), timed: false, skipped: 0, ops_read: 0 };
        loop {
            if !s.read_line()? {
                return Err("The iolog is empty.".into());
            }
            if !s.line_text()?.trim().is_empty() {
                break;
            }
        }
        s.fio_header()?;
        Ok(s)
    }

    fn fio_header(&mut self) -> Result<(), String> {
        let header = self.line_text()?.to_string();
        let version = match header.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["fio", "version", "2", "iolog"] => 2,
            ["fio", "version", "3", "iolog"] => 3,
            _ => return Err(format!("Not a fio iolog: the first line must be `fio version 2 iolog` or `fio version 3 iolog`, found `{}`.", header.trim().escape_debug())),
        };
        self.g = Grammar::Fio { version, last_t: 0 };
        self.format = format!("fio iolog v{version}");
        self.timed = version == 3;
        Ok(())
    }

    /// A blkparse text stream (no header).
    pub fn blkparse(r: R) -> Self {
        TraceStream { r, g: Grammar::Blk { base: None }, line_no: 0, buf: Vec::new(), pending: false, format: "blkparse text (Q events)".into(), timed: true, skipped: 0, ops_read: 0 }
    }

    /// A Windows ETW DiskIo CSV stream (after optional `mapio etw iolog v1` header).
    pub fn etw(r: R) -> Self {
        TraceStream { r, g: Grammar::Etw { base: None }, line_no: 0, buf: Vec::new(), pending: false, format: "etw DiskIo CSV".into(), timed: true, skipped: 0, ops_read: 0 }
    }

    /// Either format, told apart by the first line: `fio version` is an fio iolog, `mapio etw` is ETW DiskIo CSV,
    /// anything else is read as blkparse text.
    pub fn open(r: R) -> Result<Self, String> {
        let mut s = Self::blkparse(r);
        if !s.read_line()? {
            return Ok(s);
        }
        if s.buf.starts_with(b"fio version") {
            s.fio_header()?;
        } else if s.buf.starts_with(b"mapio etw") {
            let header = std::str::from_utf8(&s.buf).map_err(|_| "ETW header is not UTF-8.".to_string())?;
            if header.trim() != "mapio etw iolog v1" {
                return Err(format!("Unsupported ETW header `{}`.", header.trim().escape_debug()));
            }
            s.g = Grammar::Etw { base: None };
            s.format = "etw DiskIo CSV".into();
            s.timed = true;
        } else {
            s.pending = true;
        }
        Ok(s)
    }

    /// The error for a stream that ended with no data operation, worded for its format.
    pub fn no_ops_error(&self) -> String {
        match self.g {
            Grammar::Fio { .. } => "The iolog has no read or write records.".into(),
            Grammar::Blk { .. } => "The blktrace text has no queue (Q) read or write events.".into(),
            Grammar::Etw { .. } => "The ETW trace has no DiskIo read or write events.".into(),
        }
    }

    /// The next data operation, or None at the end of the trace. Records that are not data operations are counted in
    /// `skipped`. Any malformed line is an error naming its line number.
    pub fn next_op(&mut self) -> Result<Option<TraceOp>, String> {
        loop {
            if self.pending {
                self.pending = false;
            } else if !self.read_line()? {
                return Ok(None);
            }
            let at = self.line_no;
            let line = std::mem::take(&mut self.buf);
            let parsed = match std::str::from_utf8(&line) {
                Err(_) => Err(format!("Line {at}: not text (UTF-8).")),
                Ok(raw) => match &mut self.g {
                    Grammar::Fio { version, last_t } => fio_record(*version, last_t, raw, at),
                    Grammar::Blk { base } => blk_record(base, raw, at),
                    Grammar::Etw { base } => etw_record(base, raw, at),
                },
            };
            self.buf = line;
            match parsed? {
                Record::Op(op) => {
                    self.ops_read += 1;
                    return Ok(Some(op));
                }
                Record::Skipped => self.skipped += 1,
                Record::Blank => {}
            }
        }
    }
}

/// What one trace line holds.
enum Record {
    Op(TraceOp),
    /// A record that is not a data operation (trim, sync, file records, discards, summaries).
    Skipped,
    /// An empty line.
    Blank,
}

/// One fio iolog record. v2: `<file> <action> [offset length]`. v3: `<usec> <file> <action> [offset length]`.
/// Actions: read, write (data), trim, sync, datasync, wait (skipped), add, open, close (file records, skipped).
fn fio_record(version: u8, last_t: &mut u64, raw: &str, at: usize) -> Result<Record, String> {
    if raw.trim().is_empty() {
        return Ok(Record::Blank);
    }
    let tok: Vec<&str> = raw.split_whitespace().collect();
    let (t_ns, rest) = if version == 3 && tok.len() >= 3 && tok[0].bytes().all(|b| b.is_ascii_digit()) {
        // fio 3.43 stamps v3 records in microseconds (iolog.c:50-51, utime_since_now).
        let us: u64 = tok[0].parse().map_err(|_| format!("Line {at}: bad time `{}`.", tok[0]))?;
        let t = us.checked_mul(1_000).ok_or_else(|| format!("Line {at}: time overflows."))?;
        if t < *last_t {
            return Err(format!("Line {at}: time goes backwards ({} us before the previous record).", (*last_t - t) / 1_000));
        }
        *last_t = t;
        (t, &tok[1..])
    } else if version == 3 {
        // A v3 file record with no time (fio writes these for add/open/close) is kept at the last time seen.
        (*last_t, &tok[..])
    } else {
        (0, &tok[..])
    };
    let action = match rest.get(1) {
        Some(a) => *a,
        None => return Err(format!("Line {at}: `{}` has no action.", raw.trim().escape_debug())),
    };
    match action {
        "read" | "write" => {
            let (off, len) = match (rest.get(2), rest.get(3)) {
                (Some(o), Some(l)) if rest.len() == 4 => (o, l),
                _ => return Err(format!("Line {at}: a {action} needs an offset and a length.")),
            };
            let offset: u64 = off.parse().map_err(|_| format!("Line {at}: bad offset `{}`.", off.escape_debug()))?;
            let len: u64 = len.parse().map_err(|_| format!("Line {at}: bad length `{}`.", len.escape_debug()))?;
            if len == 0 {
                return Err(format!("Line {at}: a zero-length {action}."));
            }
            let dir = if action == "read" { TraceDir::Read } else { TraceDir::Write };
            Ok(Record::Op(TraceOp { t_ns, dir, offset, len }))
        }
        "trim" | "sync" | "datasync" | "wait" | "add" | "open" | "close" => Ok(Record::Skipped),
        other => Err(format!("Line {at}: unknown action `{}`.", other.escape_debug())),
    }
}

/// One blkparse line: a queue (`Q`) event `dev cpu seq time pid Q rwbs sector + nsectors`. Sector units are 512 bytes.
/// rwbs with `R` is a read, with `W` a write; discards (`D`), flushes and other records are skipped, and so are lines
/// that are not event records (summaries, headers).
fn blk_record(base: &mut Option<u64>, raw: &str, at: usize) -> Result<Record, String> {
    let tok: Vec<&str> = raw.split_whitespace().collect();
    if tok.len() < 10 || tok[5] != "Q" || tok[8] != "+" {
        return Ok(if raw.trim().is_empty() { Record::Blank } else { Record::Skipped });
    }
    let t = secs_to_ns(tok[3]).ok_or_else(|| format!("Line {at}: bad time `{}`.", tok[3].escape_debug()))?;
    let b = *base.get_or_insert(t);
    let t_ns = t.checked_sub(b).ok_or_else(|| format!("Line {at}: time goes backwards."))?;
    let sector: u64 = tok[7].parse().map_err(|_| format!("Line {at}: bad sector `{}`.", tok[7].escape_debug()))?;
    let nsec: u64 = tok[9].parse().map_err(|_| format!("Line {at}: bad sector count `{}`.", tok[9].escape_debug()))?;
    let rwbs = tok[6];
    if nsec == 0 || rwbs.contains('D') {
        return Ok(Record::Skipped);
    }
    let dir = if rwbs.contains('W') {
        TraceDir::Write
    } else if rwbs.contains('R') {
        TraceDir::Read
    } else {
        return Ok(Record::Skipped);
    };
    let offset = sector.checked_mul(512).ok_or_else(|| format!("Line {at}: offset overflows."))?;
    let len = nsec.checked_mul(512).ok_or_else(|| format!("Line {at}: length overflows."))?;
    Ok(Record::Op(TraceOp { t_ns, dir, offset, len }))
}

/// Reads a whole stream into a `Trace` (tests and small in-memory traces; the engine streams instead).
fn collect<R: std::io::BufRead>(mut s: TraceStream<R>) -> Result<Trace, String> {
    let mut ops = Vec::new();
    while let Some(op) = s.next_op()? {
        ops.push(op);
    }
    if ops.is_empty() {
        return Err(s.no_ops_error());
    }
    Ok(Trace { format: s.format, timed: s.timed, ops, skipped: s.skipped })
}

/// Parses fio's iolog, version 2 (no timestamps) or version 3 (a microsecond time before each record), held in memory.
/// Version 1 and anything without the header are refused, so a file is never read with the wrong grammar.
pub fn parse_fio_iolog(text: &str) -> Result<Trace, String> {
    collect(TraceStream::fio(text.as_bytes())?)
}

/// Parses Linux blktrace output as `blkparse` prints it, held in memory, keeping the queue (`Q`) events.
pub fn parse_blkparse(text: &str) -> Result<Trace, String> {
    collect(TraceStream::blkparse(text.as_bytes()))
}

fn etw_record(base: &mut Option<u64>, raw: &str, at: usize) -> Result<Record, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Record::Blank);
    }
    let cols: Vec<&str> = trimmed.split(',').map(str::trim).collect();
    if cols.len() < 4 {
        return Ok(Record::Skipped);
    }
    let dir = match cols[0] {
        "DiskIo/Read" | "Read" => TraceDir::Read,
        "DiskIo/Write" | "Write" => TraceDir::Write,
        _ => return Ok(Record::Skipped),
    };
    let t_us: u64 = cols[1].parse().map_err(|_| format!("Line {at}: bad ETW timestamp `{}`.", cols[1].escape_debug()))?;
    let t = t_us.checked_mul(1_000).ok_or_else(|| format!("Line {at}: ETW timestamp overflows."))?;
    let offset: u64 = cols[2].parse().map_err(|_| format!("Line {at}: bad ETW offset `{}`.", cols[2].escape_debug()))?;
    let len: u64 = cols[3].parse().map_err(|_| format!("Line {at}: bad ETW length `{}`.", cols[3].escape_debug()))?;
    if len == 0 {
        return Err(format!("Line {at}: ETW zero-byte operation."));
    }
    let b = *base.get_or_insert(t);
    if t < b {
        return Err(format!("Line {at}: ETW timestamp goes backwards."));
    }
    Ok(Record::Op(TraceOp { t_ns: t - b, dir, offset, len }))
}

/// Parses a Windows ETW DiskIo CSV trace (`mapio etw iolog v1` header + `DiskIo/Read|Write,t_us,offset,len`).
pub fn parse_etw_trace(text: &str) -> Result<Trace, String> {
    collect(TraceStream::open(text.as_bytes())?)
}

/// Writes a trace as fio iolog v3 for `file`, so the recording replays in fio as well. Stamps are microseconds, as fio
/// 3.43 writes them (iolog.c:50-51); sub-microsecond spacing is rounded down when the file is written.
///
/// The file name is written unquoted, and fio's reader and this module's reader split on whitespace, so a name with
/// whitespace cannot be written. The caller refuses one first (`runner::check_record`).
pub fn write_fio_v3(trace: &Trace, file: &str) -> String {
    let mut out = String::from("fio version 3 iolog\n");
    out.push_str(&format!("0 {file} add\n"));
    out.push_str(&format!("0 {file} open\n"));
    for op in &trace.ops {
        let verb = match op.dir {
            TraceDir::Read => "read",
            TraceDir::Write => "write",
        };
        out.push_str(&format!("{} {file} {verb} {} {}\n", op.t_ns / 1_000, op.offset, op.len));
    }
    let end = trace.ops.last().map_or(0, |o| o.t_ns / 1_000);
    out.push_str(&format!("{end} {file} close\n"));
    out
}

/// Busy time of a set of in-flight intervals `[start, end)` in ns: the length of their union, so overlapping requests
/// count once. Sorts the slice in place.
pub fn busy_union_ns(spans: &mut [(u64, u64)]) -> u64 {
    spans.sort_unstable_by_key(|s| s.0);
    let mut total = 0u64;
    let mut cur: Option<(u64, u64)> = None;
    for &(s, e) in spans.iter() {
        if e <= s {
            continue;
        }
        match cur {
            Some((cs, ce)) if s <= ce => cur = Some((cs, ce.max(e))),
            Some((cs, ce)) => {
                total += ce - cs;
                cur = Some((s, e));
            }
            None => cur = Some((s, e)),
        }
    }
    if let Some((cs, ce)) = cur {
        total += ce - cs;
    }
    total
}

/// Busy-time figures for one row. `busy_s` is the union of in-flight time inside the measured window; `busy_bps` is
/// the bytes moved in that window divided by `busy_s`, in bytes per second like `TestResult.mbps` (the name `mbps`
/// predates this and holds bytes per second; consumers divide by 1e6). `avg_access_us` is the mean request latency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BusyFigures {
    pub busy_s: f64,
    pub busy_bps: Option<f64>,
    pub avg_access_us: Option<f64>,
}

pub fn busy_figures(busy_ns: u64, bytes: u64, ops: u64, sum_latency_us: f64) -> BusyFigures {
    let busy_s = busy_ns as f64 / 1e9;
    BusyFigures {
        busy_s,
        busy_bps: (busy_ns > 0 && bytes > 0).then(|| bytes as f64 / busy_s),
        avg_access_us: (ops > 0).then(|| sum_latency_us / ops as f64),
    }
}

/// Shared busy-time accumulator for one pass. Every submit adds one in-flight request and every completion removes
/// one; the time while at least one request is in flight is added to `busy_ns`, but only the part inside the measured
/// window `[w0, w1)` (ns on the engine clock), so ramp-up and the drain after the stop are left out.
#[derive(Debug, Default)]
pub struct BusyClock {
    state: Mutex<BusyState>,
}

#[derive(Debug, Default)]
struct BusyState {
    inflight: i64,
    span_start: u64,
    busy_ns: u64,
}

impl BusyClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// One request was submitted (`delta` = 1) or completed (`delta` = -1) at engine time `t_ns`.
    pub fn change(&self, t_ns: u64, delta: i64, w0: u64, w1: u64) {
        let mut st = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let t = t_ns.max(st.span_start);
        if st.inflight > 0 {
            let (lo, hi) = (st.span_start.max(w0), t.min(w1));
            if hi > lo {
                st.busy_ns += hi - lo;
            }
        }
        st.inflight = (st.inflight + delta).max(0);
        st.span_start = t;
    }

    /// One request of a worker was submitted (`delta` = 1) or completed (-1). `local` is that worker's own count of
    /// requests in flight; the shared clock counts workers with at least one, so only a worker's 0 <-> 1 steps take its
    /// lock. The union of busy time is the same as counting every request: the drive is busy while any worker has one in
    /// flight.
    pub fn change_worker(&self, local: &mut i64, t_ns: u64, delta: i64, w0: u64, w1: u64) {
        let before = *local;
        *local = (before + delta).max(0);
        if (before == 0) != (*local == 0) {
            self.change(t_ns, if *local > 0 { 1 } else { -1 }, w0, w1);
        }
    }

    /// Busy time so far, ns. Requests still in flight add their span up to `t_ns`.
    pub fn busy_at(&self, t_ns: u64, w0: u64, w1: u64) -> u64 {
        let st = match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let mut busy = st.busy_ns;
        if st.inflight > 0 {
            let (lo, hi) = (st.span_start.max(w0), t_ns.max(st.span_start).min(w1));
            if hi > lo {
                busy += hi - lo;
            }
        }
        busy
    }
}

/// When each op of a replay is due, ns from the replay start. `scale` is a speed factor (2.0 replays twice as fast,
/// 0.5 at half speed). `idle_cap_ns` shortens any gap between two ops to at most that long before scaling (idle
/// compression, as PCMark's `idle_compression`); `None` keeps every gap. A v2 trace (no timestamps) is due at once.
pub fn replay_schedule(trace: &Trace, scale: f64, idle_cap_ns: Option<u64>) -> Vec<u64> {
    let mut s = Schedule::new(trace.timed, scale, idle_cap_ns);
    trace.ops.iter().map(|op| s.due(op.t_ns)).collect()
}

/// The replay schedule computed one op at a time (so a trace is never held whole): each call takes the next op's trace
/// time and returns when it is due, ns from the replay start.
#[derive(Clone, Debug)]
pub struct Schedule {
    timed: bool,
    scale: f64,
    idle_cap_ns: Option<u64>,
    at: u64,
    prev: Option<u64>,
}

impl Schedule {
    pub fn new(timed: bool, scale: f64, idle_cap_ns: Option<u64>) -> Self {
        Schedule { timed, scale, idle_cap_ns, at: 0, prev: None }
    }
    pub fn due(&mut self, t_ns: u64) -> u64 {
        if let Some(p) = self.prev {
            let mut gap = if self.timed { t_ns.saturating_sub(p) } else { 0 };
            if let Some(cap) = self.idle_cap_ns {
                gap = gap.min(cap);
            }
            self.at = self.at.saturating_add(gap);
        }
        self.prev = Some(t_ns);
        ((self.at as f64) / self.scale) as u64
    }
}

/// What a replay row did with its trace: how many data operations the trace holds and how many the row issued before
/// it ended. `truncated` is true when the row stopped before the trace ended (a stop, a failure or the time cap).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReplayReport {
    /// The trace's format as read (`fio iolog v2`, `fio iolog v3`, `blkparse text (Q events)`, `MapIO recording`).
    pub format: String,
    /// False for an untimed trace (v2): its requests replay back to back and have no intended time.
    pub timed: bool,
    pub traced_ops: u64,
    pub issued_ops: u64,
}

impl ReplayReport {
    pub fn truncated(&self) -> bool {
        self.issued_ops < self.traced_ops
    }
}

/// What a whole trace holds, found in one streaming pass before any I/O (nothing per op is kept): the counts the row's
/// checks need, the one request size, and when the last op is due (sizes the row's timeline).
#[derive(Clone, Debug, PartialEq)]
pub struct ReplayScan {
    pub format: String,
    pub timed: bool,
    pub ops: u64,
    pub reads: u64,
    pub writes: u64,
    pub total_bytes: u64,
    pub bs: u64,
    /// When the last op is due, ns from the replay start (scaled and idle-capped; 0 for an untimed trace).
    pub last_due_ns: u64,
}

/// At most this many distinct request sizes are counted for the "mixes N sizes" message (memory stays flat).
const MAX_SIZES_COUNTED: usize = 64;

/// Checks a trace against a test file before any I/O, reading it once as a stream. Refused with a reason when: the
/// trace has no data operation, mixes request sizes (the engine's slots have one size), a request is not a multiple of
/// `align` bytes (O_DIRECT needs whole aligned blocks), an offset is not aligned, or a request ends past `file_size`.
pub fn scan_replay<R: std::io::BufRead>(s: &mut TraceStream<R>, file_size: u64, align: u64, sched: &mut Schedule) -> Result<ReplayScan, String> {
    let mut sizes = std::collections::BTreeSet::new();
    let mut first_bad: Option<String> = None;
    let (mut ops, mut reads, mut writes, mut total, mut last_due) = (0u64, 0u64, 0u64, 0u64, 0u64);
    while let Some(op) = s.next_op()? {
        ops += 1;
        if op.dir == TraceDir::Read { reads += 1 } else { writes += 1 }
        total = total.saturating_add(op.len);
        last_due = sched.due(op.t_ns);
        if sizes.len() <= MAX_SIZES_COUNTED {
            sizes.insert(op.len);
        }
        if first_bad.is_none() {
            first_bad = op_problem(ops, &op, file_size, align);
        }
    }
    if ops == 0 {
        return Err(format!("Refused: {}", s.no_ops_error()));
    }
    if sizes.len() != 1 {
        let n = if sizes.len() > MAX_SIZES_COUNTED { format!("more than {MAX_SIZES_COUNTED}") } else { sizes.len().to_string() };
        return Err(format!("Refused: the trace mixes {n} request sizes; a replay needs one size (the engine's slots are one size)."));
    }
    let bs = *sizes.iter().next().expect("one size");
    if align == 0 || bs % align != 0 {
        return Err(format!("Refused: the trace request size {bs} B is not a multiple of the {align} B alignment the file needs."));
    }
    if let Some(e) = first_bad {
        return Err(e);
    }
    Ok(ReplayScan { format: s.format.clone(), timed: s.timed, ops, reads, writes, total_bytes: total, bs, last_due_ns: last_due })
}

/// Why op number `n` (from 1) cannot replay on a file of `file_size` bytes: not aligned, or ends past the file.
fn op_problem(n: u64, op: &TraceOp, file_size: u64, align: u64) -> Option<String> {
    if align == 0 || !op.offset.is_multiple_of(align) {
        return Some(format!("Refused: trace op {n} at offset {} is not aligned to {align} B.", op.offset));
    }
    let end = op.offset.saturating_add(op.len);
    if end > file_size {
        return Some(format!("Refused: trace op {n} ends at {end} B, past the test file's {file_size} B."));
    }
    None
}

/// Checks a trace held in memory (tests). Returns the one request size. Same rules as `scan_replay`.
pub fn validate_replay(trace: &Trace, file_size: u64, align: u64) -> Result<u64, String> {
    let mut sizes = std::collections::BTreeSet::new();
    let mut first_bad = None;
    for (i, op) in trace.ops.iter().enumerate() {
        sizes.insert(op.len);
        if first_bad.is_none() {
            first_bad = op_problem(i as u64 + 1, op, file_size, align);
        }
    }
    if trace.ops.is_empty() {
        return Err("Refused: the trace has no data operations.".into());
    }
    if sizes.len() != 1 {
        return Err(format!("Refused: the trace mixes {} request sizes; a replay needs one size (the engine's slots are one size).", sizes.len()));
    }
    let bs = *sizes.iter().next().expect("one size");
    if align == 0 || bs % align != 0 {
        return Err(format!("Refused: the trace request size {bs} B is not a multiple of the {align} B alignment the file needs."));
    }
    first_bad.map_or(Ok(bs), Err)
}

/// A replay prepared for the engine: what the checking pass found and the settings the schedule uses. The ops
/// themselves are not held: a `ReplayCursor` reads them from the file while the row runs.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplayPlan {
    pub scan: ReplayScan,
    pub scale: f64,
    pub idle_cap_ns: Option<u64>,
    pub file_size: u64,
    pub align: u64,
}

impl ReplayPlan {
    pub fn timed(&self) -> bool {
        self.scan.timed
    }
}

/// The source of a replay's lines: the trace file (buffered) or, in tests, bytes in memory.
pub type TraceSource = Box<dyn std::io::BufRead + Send>;

/// Reads a replay's ops while the row runs, one at a time with one op of lookahead, and computes each op's due time
/// on the fly. Memory is flat for any trace length. Each op is checked again against the plan (the file may have
/// changed since the checking pass): a mismatch, a read error or a trace that ends early stops the replay and is
/// kept in `error`, and the row fails with it. At most `plan.scan.ops` ops are given out.
pub struct ReplayCursor {
    stream: TraceStream<TraceSource>,
    sched: Schedule,
    plan: ReplayPlan,
    peeked: Option<(TraceOp, u64)>,
    given: u64,
    pub error: Option<String>,
}

impl ReplayCursor {
    pub fn new(src: TraceSource, plan: &ReplayPlan) -> Result<Self, String> {
        let stream = TraceStream::open(src)?;
        if stream.format != plan.scan.format {
            return Err(format!("The trace changed after it was checked: it now reads as {}, not {}.", stream.format, plan.scan.format));
        }
        Ok(ReplayCursor { stream, sched: Schedule::new(plan.scan.timed, plan.scale, plan.idle_cap_ns), plan: plan.clone(), peeked: None, given: 0, error: None })
    }

    pub fn timed(&self) -> bool {
        self.plan.scan.timed
    }

    /// The next op and when it is due (ns from the replay start), without taking it. None when the replay is over.
    pub fn peek(&mut self) -> Option<(TraceOp, u64)> {
        if self.peeked.is_none() && self.error.is_none() && self.given < self.plan.scan.ops {
            match self.stream.next_op() {
                Ok(Some(op)) => {
                    let n = self.given + 1;
                    let bad = if op.len != self.plan.scan.bs { Some(format!("op {n} is {} B, not {} B", op.len, self.plan.scan.bs)) } else { op_problem(n, &op, self.plan.file_size, self.plan.align) };
                    match bad {
                        Some(why) => self.error = Some(format!("The trace changed after it was checked: {why}.")),
                        None => self.peeked = Some((op, self.sched.due(op.t_ns))),
                    }
                }
                Ok(None) => self.error = Some(format!("The trace changed after it was checked: it ended after {} of {} ops.", self.given, self.plan.scan.ops)),
                Err(e) => self.error = Some(format!("The trace could not be read during the replay: {e}")),
            }
        }
        self.peeked
    }

    /// Takes the next op (None when the replay is over).
    pub fn take(&mut self) -> Option<TraceOp> {
        let p = self.peek();
        if p.is_some() {
            self.peeked = None;
            self.given += 1;
        }
        p.map(|(op, _)| op)
    }

    /// Ops given out so far.
    pub fn given(&self) -> u64 {
        self.given
    }
}

/// Opens a trace file for reading, refusing anything that is not a regular file before it is opened (a FIFO would block
/// the open, a device or a directory is not a trace). The path has been resolved inside the trace folder. On Linux the
/// open adds O_NONBLOCK, so a file swapped for a FIFO after the check cannot block it, and the handle is checked to be a
/// regular file again.
pub fn open_trace_file(path: &std::path::Path) -> Result<std::fs::File, String> {
    let md = std::fs::metadata(path).map_err(|e| format!("cannot read the trace: {e}"))?;
    if !md.is_file() {
        return Err("the trace is not a regular file".into());
    }
    let mut oo = std::fs::OpenOptions::new();
    oo.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        oo.custom_flags(0o4000); // O_NONBLOCK (asm-generic/fcntl.h); reads of a regular file are not affected.
    }
    let f = oo.open(path).map_err(|e| format!("cannot open the trace: {e}"))?;
    let md2 = f.metadata().map_err(|e| format!("cannot read the opened trace: {e}"))?;
    if !md2.is_file() {
        return Err("the opened trace is not a regular file".into());
    }
    Ok(f)
}

/// A recording written as the row runs: each submitted request is one fio v3 line in a buffered writer that is flushed
/// at least every `FLUSH_EVERY`, so nothing is held whole in memory and a recording can run for as long as the row
/// does. The first write error is kept (the row then fails with it); later records are dropped.
pub struct RecordSink<W: std::io::Write> {
    w: std::io::BufWriter<W>,
    file: String,
    last_flush: std::time::Instant,
    last_us: u64,
    closed: bool,
    pub ops: u64,
    pub error: Option<String>,
}

/// A row that stops or fails ends without `finish`: dropping the sink still writes the close record and flushes, so the
/// recording on disk is a complete iolog of what was submitted.
impl<W: std::io::Write> Drop for RecordSink<W> {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// How often a recording is flushed to the file while the row runs.
pub const RECORD_FLUSH_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

impl<W: std::io::Write> RecordSink<W> {
    /// Starts a recording into `w` (a file `check_record` created new) for test file `file`: header, add, open.
    pub fn new(w: W, file: &str) -> Self {
        let mut s = RecordSink { w: std::io::BufWriter::with_capacity(64 << 10, w), file: file.to_string(), last_flush: std::time::Instant::now(), last_us: 0, closed: false, ops: 0, error: None };
        s.put(format_args!("fio version 3 iolog\n0 {file} add\n0 {file} open\n"));
        s
    }

    fn put(&mut self, a: std::fmt::Arguments) {
        use std::io::Write as _;
        if self.error.is_none() {
            if let Err(e) = self.w.write_fmt(a) {
                self.error = Some(e.to_string());
            }
        }
    }

    /// One submitted request at engine time `t_ns` (stamped in microseconds, as fio 3.43 writes them).
    pub fn op(&mut self, t_ns: u64, dir: TraceDir, offset: u64, len: u64) {
        if self.closed {
            return;
        }
        let verb = match dir {
            TraceDir::Read => "read",
            TraceDir::Write => "write",
        };
        let us = t_ns / 1_000;
        self.last_us = self.last_us.max(us);
        let file = std::mem::take(&mut self.file);
        self.put(format_args!("{us} {file} {verb} {offset} {len}\n"));
        self.file = file;
        self.ops += 1;
        if self.last_flush.elapsed() >= RECORD_FLUSH_EVERY {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        use std::io::Write as _;
        self.last_flush = std::time::Instant::now();
        if self.error.is_none() {
            if let Err(e) = self.w.flush() {
                self.error = Some(e.to_string());
            }
        }
    }

    /// Ends the recording (close record, flush), or returns the first write error. Records after this are not written.
    pub fn finish(&mut self) -> Result<(), String> {
        if self.closed {
            return self.error.clone().map_or(Ok(()), Err);
        }
        let (us, file) = (self.last_us, self.file.clone());
        self.put(format_args!("{us} {file} close\n"));
        self.flush();
        self.closed = true;
        self.error.clone().map_or(Ok(()), Err)
    }

    /// The writer under the buffer (tests: to see that lines reach it before the end).
    pub fn get_ref(&self) -> &W {
        self.w.get_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V2: &str = "fio version 2 iolog\n/t.bin add\n/t.bin open\n/t.bin write 0 4096\n/t.bin read 8192 4096\n/t.bin trim 0 4096\n/t.bin sync\n/t.bin close\n";
    // v3 stamps are microseconds (fio 3.43 iolog.c:50-51 prints utime_since_now, which returns microseconds).
    const V3: &str = "fio version 3 iolog\n0 /t.bin add\n0 /t.bin open\n5000 /t.bin write 0 4096\n5000 /t.bin read 4096 4096\n12000 /t.bin write 8192 4096\n20000 /t.bin close\n";
    // Written by fio 3.43's own log_io_u/log_file format strings (iolog.c:50-51 and 76-77) for a job with three
    // requests, stamps in microseconds from the start of the run. Recorded here as the reference grammar.
    const FIO343_V3: &str = "fio version 3 iolog\n0 /mnt/t/mapio.bin add\n0 /mnt/t/mapio.bin open\n130 /mnt/t/mapio.bin write 0 4096\n1999 /mnt/t/mapio.bin read 4096 4096\n2000000 /mnt/t/mapio.bin write 8192 4096\n2000001 /mnt/t/mapio.bin close\n";
    const BLK: &str = "  8,0    3        1     0.000000000  4162  Q   W 223490 + 8 [fio]\n  8,0    3        2     0.000100500  4162  Q   R 2048 + 16 [fio]\n  8,0    3        3     0.000200000  4162  D   R 2048 + 16 [fio]\n  8,0    3        4     0.000300000  4162  Q  WS 4096 + 8 [fio]\n  8,0    3        5     0.000400000  4162  Q   D 0 + 8 [fio]\nCPU0 (8,0):\n Total (8,0):\n";

    #[test]
    fn fio_v2_reads_data_records_and_skips_the_rest() {
        let t = parse_fio_iolog(V2).unwrap();
        assert_eq!(t.format, "fio iolog v2");
        assert!(!t.timed);
        assert_eq!(t.ops.len(), 2);
        assert_eq!(t.ops[0], TraceOp { t_ns: 0, dir: TraceDir::Write, offset: 0, len: 4096 });
        assert_eq!(t.ops[1].dir, TraceDir::Read);
        assert_eq!(t.skipped, 5);
    }

    #[test]
    fn fio_v3_keeps_microsecond_times_as_ns() {
        let t = parse_fio_iolog(V3).unwrap();
        assert!(t.timed);
        let times: Vec<u64> = t.ops.iter().map(|o| o.t_ns).collect();
        assert_eq!(times, vec![5_000_000, 5_000_000, 12_000_000]);
        assert_eq!(t.ops[2].offset, 8192);
    }

    #[test]
    fn fio_343_reference_file_reads_with_microsecond_stamps() {
        let t = parse_fio_iolog(FIO343_V3).unwrap();
        let times: Vec<u64> = t.ops.iter().map(|o| o.t_ns).collect();
        // 130 us, 1999 us, 2000000 us (2 s): the last op is 2 s into the run, not 2000 s.
        assert_eq!(times, vec![130_000, 1_999_000, 2_000_000_000]);
        assert_eq!(t.skipped, 3, "add, open and close are file records");
    }

    #[test]
    fn fio_refuses_a_missing_header_a_bad_action_and_backwards_time() {
        assert!(parse_fio_iolog("/t.bin write 0 4096\n").unwrap_err().contains("Not a fio iolog"));
        assert!(parse_fio_iolog("fio version 1 iolog\n/t write 0 4096\n").is_err());
        let bad = "fio version 2 iolog\n/t.bin frob 0 4096\n";
        assert!(parse_fio_iolog(bad).unwrap_err().contains("unknown action `frob`"));
        let back = "fio version 3 iolog\n9 /t.bin write 0 4096\n3 /t.bin write 0 4096\n";
        assert!(parse_fio_iolog(back).unwrap_err().contains("goes backwards"));
        assert!(parse_fio_iolog("fio version 2 iolog\n/t.bin write 0 0\n").is_err());
        assert!(parse_fio_iolog("fio version 2 iolog\n/t.bin add\n").unwrap_err().contains("no read or write"));
    }

    #[test]
    fn blkparse_keeps_queue_events_in_bytes_and_relative_time() {
        let t = parse_blkparse(BLK).unwrap();
        assert_eq!(t.format, "blkparse text (Q events)");
        assert!(t.timed);
        assert_eq!(t.ops.len(), 3, "Q W, Q R, and Q WS; D and Q D are skipped");
        assert_eq!(t.ops[0], TraceOp { t_ns: 0, dir: TraceDir::Write, offset: 223490 * 512, len: 4096 });
        assert_eq!(t.ops[1], TraceOp { t_ns: 100_500, dir: TraceDir::Read, offset: 2048 * 512, len: 16 * 512 });
        assert_eq!(t.ops[2].dir, TraceDir::Write);
        assert_eq!(t.ops[2].t_ns, 300_000);
        assert!(t.skipped >= 3);
    }

    #[test]
    fn blkparse_refuses_a_file_with_no_queue_events() {
        assert!(parse_blkparse("  8,0 3 1 0.0 4162 C W 1 + 8 [0]\n").unwrap_err().contains("no queue"));
        assert_eq!(secs_to_ns("1.5"), Some(1_500_000_000));
        assert_eq!(secs_to_ns("0.000000001"), Some(1));
        assert_eq!(secs_to_ns("0.0000000011"), None);
    }

    #[test]
    fn etw_trace_parses_diskio_events_in_relative_time() {
        let etw = "mapio etw iolog v1\nDiskIo/Flush,1000,0,0\nDiskIo/Read,1500,4096,8192\nDiskIo/Write,2000,16384,4096\n";
        let t = parse_etw_trace(etw).unwrap();
        assert_eq!(t.format, "etw DiskIo CSV");
        assert!(t.timed);
        assert_eq!(t.skipped, 1);
        assert_eq!(t.ops, vec![
            TraceOp { t_ns: 0, dir: TraceDir::Read, offset: 4096, len: 8192 },
            TraceOp { t_ns: 500_000, dir: TraceDir::Write, offset: 16384, len: 4096 },
        ]);
        assert!(parse_etw_trace("mapio etw iolog v1\nDiskIo/Flush,1000,0,0\n").unwrap_err().contains("no DiskIo"));
    }

    #[test]
    fn writer_round_trips_through_the_v3_reader() {
        let t = parse_fio_iolog(V3).unwrap();
        let text = write_fio_v3(&t, "/t.bin");
        assert!(text.starts_with("fio version 3 iolog\n"));
        let back = parse_fio_iolog(&text).unwrap();
        assert_eq!(back.ops, t.ops);
    }

    #[test]
    fn writer_stamps_microseconds_so_sub_millisecond_spacing_survives() {
        let t = Trace {
            format: "MapIO recording".into(),
            timed: true,
            ops: vec![
                TraceOp { t_ns: 0, dir: TraceDir::Write, offset: 0, len: 4096 },
                TraceOp { t_ns: 1_500_000, dir: TraceDir::Read, offset: 4096, len: 4096 },
                TraceOp { t_ns: 1_501_000, dir: TraceDir::Write, offset: 8192, len: 4096 },
            ],
            skipped: 0,
        };
        let text = write_fio_v3(&t, "/t.bin");
        assert!(text.contains("1500 /t.bin read 4096 4096\n"), "{text}");
        assert!(text.contains("1501 /t.bin write 8192 4096\n"), "{text}");
        assert_eq!(parse_fio_iolog(&text).unwrap().ops, t.ops, "a 1 us spacing survives the round trip");
    }

    #[test]
    fn busy_union_counts_overlap_once_and_skips_empty_spans() {
        let mut s = vec![(0, 10), (5, 20), (30, 40), (40, 40), (100, 90)];
        assert_eq!(busy_union_ns(&mut s), 30);
        let mut none: Vec<(u64, u64)> = vec![];
        assert_eq!(busy_union_ns(&mut none), 0);
        let mut nested = vec![(0, 100), (10, 20), (50, 60)];
        assert_eq!(busy_union_ns(&mut nested), 100);
    }

    #[test]
    fn busy_figures_divide_bytes_by_busy_time_and_average_latency() {
        let f = busy_figures(2_000_000_000, 4_000_000_000, 1000, 5_000.0);
        assert_eq!(f.busy_s, 2.0);
        // Bytes per second, the unit of TestResult.mbps (4e9 B over 2 s is 2e9 B/s, not 2000 MB/s by a 1e6 slip).
        assert_eq!(f.busy_bps, Some(2_000_000_000.0));
        assert_eq!(f.avg_access_us, Some(5.0));
        let idle = busy_figures(0, 0, 0, 0.0);
        assert_eq!(idle.busy_bps, None);
        assert_eq!(idle.avg_access_us, None);
    }

    #[test]
    fn per_worker_busy_steps_give_the_same_busy_time_as_counting_every_request() {
        // Two workers, overlapping requests; window [10, 1000).
        let events: [(usize, u64, i64); 10] = [(0, 0, 1), (0, 5, 1), (1, 20, 1), (0, 30, -1), (0, 40, -1), (1, 50, -1), (1, 100, 1), (1, 130, 1), (1, 160, -1), (1, 200, -1)];
        let all = BusyClock::new();
        let per = BusyClock::new();
        let mut local = [0i64; 2];
        for &(w, t, d) in &events {
            all.change(t, d, 10, 1000);
            per.change_worker(&mut local[w], t, d, 10, 1000);
        }
        assert_eq!(all.busy_at(300, 10, 1000), 140);
        assert_eq!(per.busy_at(300, 10, 1000), 140);
        // Still in flight: the open span counts up to the reading time.
        let mut l = 0i64;
        per.change_worker(&mut l, 400, 1, 10, 1000);
        per.change_worker(&mut l, 410, 1, 10, 1000);
        assert_eq!(per.busy_at(450, 10, 1000), 190);
    }

    #[test]
    fn busy_clock_adds_only_time_with_something_in_flight_inside_the_window() {
        let c = BusyClock::new();
        // Window [100, 1000). Request A in flight 50..300, B in flight 200..400, idle 400..500, C 500..900.
        c.change(50, 1, 100, 1000);
        c.change(200, 1, 100, 1000);
        c.change(300, -1, 100, 1000);
        c.change(400, -1, 100, 1000);
        c.change(500, 1, 100, 1000);
        c.change(900, -1, 100, 1000);
        // Union inside the window: 100..400 (300 ns) plus 500..900 (400 ns).
        assert_eq!(c.busy_at(1000, 100, 1000), 700);
    }

    #[test]
    fn busy_clock_counts_an_open_span_up_to_the_read_time() {
        let c = BusyClock::new();
        c.change(0, 1, 0, 10_000);
        assert_eq!(c.busy_at(250, 0, 10_000), 250);
        assert_eq!(c.busy_at(250, 0, 100), 100);
    }

    #[test]
    fn replay_keeps_original_gaps_and_scales_them() {
        let t = parse_fio_iolog(V3).unwrap();
        assert_eq!(replay_schedule(&t, 1.0, None), vec![0, 0, 7_000_000]);
        assert_eq!(replay_schedule(&t, 2.0, None), vec![0, 0, 3_500_000]);
    }

    #[test]
    fn idle_compression_caps_every_gap() {
        let text = "fio version 3 iolog\n0 /t write 0 4096\n1000000 /t write 4096 4096\n1010000 /t write 8192 4096\n";
        let t = parse_fio_iolog(text).unwrap();
        // A 1000 ms gap (1000000 us) is cut to the 50 ms cap; the 10 ms gap is under it and stays.
        assert_eq!(replay_schedule(&t, 1.0, Some(50_000_000)), vec![0, 50_000_000, 60_000_000]);
        // With a 5 ms cap both gaps are cut to 5 ms.
        assert_eq!(replay_schedule(&t, 1.0, Some(5_000_000)), vec![0, 5_000_000, 10_000_000]);
    }

    #[test]
    fn v2_trace_replays_back_to_back() {
        let t = parse_fio_iolog(V2).unwrap();
        assert_eq!(replay_schedule(&t, 1.0, None), vec![0, 0]);
    }

    #[test]
    fn replay_report_is_truncated_only_when_fewer_ops_were_issued() {
        let rep = |traced_ops, issued_ops| ReplayReport { traced_ops, issued_ops, ..Default::default() };
        assert!(rep(10, 9).truncated());
        assert!(!rep(10, 10).truncated());
        assert!(!rep(10, 11).truncated());
    }

    /// A v2 trace of `n` 4 KiB reads generated as it is read: the bytes never exist all at once. `produced` counts the
    /// bytes handed out so far, so a test can see how far ahead of the parser the reading got.
    struct GenTrace {
        n: u64,
        i: u64,
        line: Vec<u8>,
        pos: usize,
        produced: std::sync::Arc<std::sync::atomic::AtomicU64>,
    }
    impl GenTrace {
        fn new(n: u64) -> (Self, std::sync::Arc<std::sync::atomic::AtomicU64>) {
            let p = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
            (GenTrace { n, i: 0, line: b"fio version 2 iolog\n".to_vec(), pos: 0, produced: p.clone() }, p)
        }
    }
    impl std::io::Read for GenTrace {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            if self.pos == self.line.len() {
                if self.i == self.n {
                    return Ok(0);
                }
                self.line = format!("/t.bin read {} 4096\n", (self.i % 1024) * 4096).into_bytes();
                self.pos = 0;
                self.i += 1;
            }
            let k = out.len().min(self.line.len() - self.pos);
            out[..k].copy_from_slice(&self.line[self.pos..self.pos + k]);
            self.pos += k;
            self.produced.fetch_add(k as u64, std::sync::atomic::Ordering::Relaxed);
            Ok(k)
        }
    }

    #[test]
    fn a_trace_far_larger_than_the_read_buffer_streams_through_the_scan_and_the_cursor() {
        // 2 million records, about 50 MB of text, read through an 8 KiB buffer.
        let n = 2_000_000u64;
        let (g, produced) = GenTrace::new(n);
        let mut s = TraceStream::open(std::io::BufReader::with_capacity(8 << 10, g)).unwrap();
        let first = s.next_op().unwrap().unwrap();
        assert_eq!(first, TraceOp { t_ns: 0, dir: TraceDir::Read, offset: 0, len: 4096 });
        let ahead = produced.load(std::sync::atomic::Ordering::Relaxed);
        assert!(ahead <= 8 << 10, "the first op came after reading {ahead} bytes: the reader is not streaming");
        let mut sched = Schedule::new(s.timed, 1.0, None);
        let scan = scan_replay(&mut s, 4 << 20, 4096, &mut sched).unwrap();
        assert_eq!(scan.ops + 1, n, "every record after the first is counted");
        assert!(produced.load(std::sync::atomic::Ordering::Relaxed) > 40_000_000, "the whole input was read");
        // The cursor gives out the plan's ops one at a time from a fresh stream.
        let (g, produced) = GenTrace::new(n);
        let plan = ReplayPlan { scan: ReplayScan { ops: n, ..scan }, scale: 1.0, idle_cap_ns: None, file_size: 4 << 20, align: 4096 };
        let mut c = ReplayCursor::new(Box::new(std::io::BufReader::with_capacity(8 << 10, g)), &plan).unwrap();
        assert!(c.take().is_some());
        assert!(produced.load(std::sync::atomic::Ordering::Relaxed) <= 8 << 10);
        let mut k = 1u64;
        while c.take().is_some() {
            k += 1;
        }
        assert_eq!((k, c.error.as_deref()), (n, None));
    }

    #[test]
    fn a_line_longer_than_the_limit_is_refused_not_read_whole() {
        let mut text = b"fio version 2 iolog\n/t.bin write 0 4096\n".to_vec();
        text.extend(std::iter::repeat_n(b'x', MAX_TRACE_LINE + 10));
        let mut s = TraceStream::open(&text[..]).unwrap();
        assert!(s.next_op().unwrap().is_some());
        assert!(s.next_op().unwrap_err().contains("longer than 4096 bytes"));
        // A line of exactly the limit (plus its line break) is fine.
        let mut ok = b"fio version 2 iolog\n".to_vec();
        let rec = b"/t.bin write 0 4096";
        ok.extend_from_slice(rec);
        ok.extend(std::iter::repeat_n(b' ', MAX_TRACE_LINE - rec.len()));
        ok.push(b'\n');
        assert!(TraceStream::open(&ok[..]).unwrap().next_op().unwrap().is_some());
        assert!(TraceStream::open(&b"fio version 2 iolog\n/t.bin write 0 4096\xff\n"[..]).unwrap().next_op().unwrap_err().contains("UTF-8"));
    }

    #[test]
    fn the_stream_reads_both_formats_with_their_original_line_numbers() {
        let blk = collect(TraceStream::open(BLK.as_bytes()).unwrap()).unwrap();
        assert_eq!(blk, parse_blkparse(BLK).unwrap());
        assert_eq!(collect(TraceStream::open(V3.as_bytes()).unwrap()).unwrap(), parse_fio_iolog(V3).unwrap());
        let e = parse_fio_iolog("fio version 2 iolog\n\n/t.bin frob 0 4096\n").unwrap_err();
        assert!(e.starts_with("Line 3:"), "{e}");
        assert!(collect(TraceStream::open(&b""[..]).unwrap()).unwrap_err().contains("no queue"));
    }

    #[test]
    fn the_cursor_stops_with_an_error_when_the_trace_changed_after_the_check() {
        let plan = |ops: u64| ReplayPlan {
            scan: ReplayScan { format: "fio iolog v3".into(), timed: true, ops, reads: 0, writes: ops, total_bytes: ops * 4096, bs: 4096, last_due_ns: 0 },
            scale: 1.0,
            idle_cap_ns: None,
            file_size: 1 << 20,
            align: 4096,
        };
        let src = |t: &'static str| -> TraceSource { Box::new(t.as_bytes()) };
        // Shorter than checked.
        let mut c = ReplayCursor::new(src("fio version 3 iolog\n0 /t write 0 4096\n"), &plan(2)).unwrap();
        assert!(c.take().is_some() && c.take().is_none());
        assert!(c.error.as_deref().unwrap().contains("ended after 1 of 2"));
        // A different size, or past the file.
        let mut c = ReplayCursor::new(src("fio version 3 iolog\n0 /t write 0 8192\n"), &plan(1)).unwrap();
        assert!(c.take().is_none() && c.error.as_deref().unwrap().contains("8192 B"));
        let mut c = ReplayCursor::new(src("fio version 3 iolog\n0 /t write 1048576 4096\n"), &plan(1)).unwrap();
        assert!(c.take().is_none() && c.error.as_deref().unwrap().contains("past the test file"));
        // Longer than checked: only the checked ops are given out.
        let mut c = ReplayCursor::new(src("fio version 3 iolog\n0 /t write 0 4096\n5 /t write 4096 4096\n"), &plan(1)).unwrap();
        assert!(c.take().is_some() && c.take().is_none() && c.error.is_none());
        // Another format.
        assert!(ReplayCursor::new(src("fio version 2 iolog\n/t write 0 4096\n"), &plan(1)).err().unwrap().contains("changed"));
        // Due times are computed as the ops are read.
        let mut c = ReplayCursor::new(src("fio version 3 iolog\n100 /t write 0 4096\n5100 /t write 4096 4096\n"), &plan(2)).unwrap();
        assert_eq!(c.peek().map(|p| p.1), Some(0));
        c.take();
        assert_eq!(c.peek().map(|p| p.1), Some(5_000_000));
    }

    #[test]
    fn a_recording_streams_to_its_writer_while_the_row_runs() {
        let mut s = RecordSink::new(Vec::new(), "/t.bin");
        for i in 0..20_000u64 {
            s.op(i * 1_000, if i % 2 == 0 { TraceDir::Write } else { TraceDir::Read }, (i % 256) * 4096, 4096);
        }
        // The buffer is 64 KiB: the 20 000 lines (about 500 KB) reached the writer before the end.
        assert!(s.get_ref().len() > 400_000, "only {} bytes reached the writer", s.get_ref().len());
        s.finish().unwrap();
        let text = String::from_utf8(s.get_ref().clone()).unwrap();
        let back = parse_fio_iolog(&text).unwrap();
        assert_eq!(back.ops.len(), 20_000);
        assert_eq!(back.ops[1], TraceOp { t_ns: 1_000, dir: TraceDir::Read, offset: 4096, len: 4096 });
        assert!(text.ends_with("19999 /t.bin close\n"), "{}", &text[text.len() - 40..]);
    }

    #[test]
    fn a_recording_dropped_without_finish_still_gets_its_close_record() {
        // A stopped or failed row ends without `finish`: dropping the sink closes and flushes the recording.
        #[derive(Clone, Default)]
        struct Shared(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Shared {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let out = Shared::default();
        {
            let mut s = RecordSink::new(out.clone(), "/t.bin");
            s.op(7_000, TraceDir::Write, 0, 4096);
        }
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        assert!(text.ends_with("7 /t.bin write 0 4096\n7 /t.bin close\n"), "{text}");
    }

    #[test]
    fn a_recording_keeps_its_first_write_error() {
        struct Full;
        impl std::io::Write for Full {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("disk full"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut s = RecordSink::new(Full, "/t.bin");
        for i in 0..10_000u64 {
            s.op(i, TraceDir::Write, 0, 4096);
        }
        assert!(s.finish().unwrap_err().contains("disk full"));
    }

    #[test]
    fn only_a_regular_file_is_opened_as_a_trace() {
        let Some(dir) = crate::bench::scratch_dir("trace-open") else { return };
        let f = dir.join("t.iolog");
        std::fs::write(&f, "fio version 2 iolog\n/t write 0 4096\n").unwrap();
        assert!(open_trace_file(&f).is_ok());
        assert_eq!(open_trace_file(&dir).unwrap_err(), "the trace is not a regular file");
        assert!(open_trace_file(&dir.join("missing")).is_err());
        #[cfg(unix)]
        {
            // A device is refused from its metadata, before any open.
            assert_eq!(open_trace_file(std::path::Path::new("/dev/null")).unwrap_err(), "the trace is not a regular file");
            // A FIFO would block an open: it is refused before one (the test would hang otherwise).
            let fifo = dir.join("fifo");
            let made = std::process::Command::new("mkfifo").arg(&fifo).status().map(|s| s.success()).unwrap_or(false);
            assert!(made, "mkfifo failed");
            assert_eq!(open_trace_file(&fifo).unwrap_err(), "the trace is not a regular file");
            // A link to a folder is the folder.
            let link = dir.join("to-dir");
            std::os::unix::fs::symlink(&dir, &link).unwrap();
            assert_eq!(open_trace_file(&link).unwrap_err(), "the trace is not a regular file");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validation_refuses_mixed_sizes_misalignment_and_overrun() {
        let t = parse_fio_iolog(V3).unwrap();
        assert_eq!(validate_replay(&t, 1 << 20, 4096), Ok(4096));
        let mixed = parse_fio_iolog("fio version 3 iolog\n0 /t write 0 4096\n1 /t write 4096 8192\n").unwrap();
        assert!(validate_replay(&mixed, 1 << 20, 4096).unwrap_err().contains("mixes 2 request sizes"));
        let odd = parse_fio_iolog("fio version 3 iolog\n0 /t write 512 512\n").unwrap();
        assert!(validate_replay(&odd, 1 << 20, 4096).unwrap_err().contains("not a multiple"));
        let shifted = parse_fio_iolog("fio version 3 iolog\n0 /t write 100 4096\n").unwrap();
        assert!(validate_replay(&shifted, 1 << 20, 4096).unwrap_err().contains("not aligned"));
        assert!(validate_replay(&t, 8192, 4096).unwrap_err().contains("past the test file"));
    }
}

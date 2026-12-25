use super::*;
use super::verify::{self, stamp_request, ReadChecker, Stamp, VerifyCtx};

/// A random number in 0..n from a 64-bit random value, by multiply-high: no modulo bias, no division.
pub(super) fn below(x: u64, n: u64) -> u64 {
    ((x as u128 * n as u128) >> 64) as u64
}

/// Mixes a fixed seed with the test and pass numbers (splitmix64), so every pass of a fixed-seed run still gets
/// its own offsets, the same ones on every rerun.
pub(super) fn mix_seed(seed: u64, test: u64, pass: u64) -> u64 {
    let mut z = seed ^ test.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ pass.wrapping_mul(0xD1B5_4A32_D192_ED69);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)).max(1)
}

/// Pattern "unique": writes a 16-byte tag (worker and write sequence; byte offset of the unit) at the start of
/// every 4 KiB unit of `buf`, so no two written units are alike. Only ever called on an idle buffer.
pub(super) fn tag_block(buf: &mut [u8], worker: u32, seq: u64, off: u64) {
    let tag = ((worker as u64) << 48) ^ seq;
    for (u, unit) in buf.chunks_mut(4096).enumerate() {
        if unit.len() >= 16 {
            unit[..8].copy_from_slice(&tag.to_le_bytes());
            unit[8..16].copy_from_slice(&(off + u as u64 * 4096).to_le_bytes());
        }
    }
}

/// Patterns whose writes are tagged per 4 KiB unit: "random" (the default) and "unique". The buffer keeps its
/// random fill, so no request pays to regenerate data, but a fresh tag before every write and in the prepared file makes
/// every written 4 KiB unit different, so a deduplicating drive gets nothing to merge, whether the unit comes from the
/// reused slot buffer, the 4 MiB-periodic fill, or data a mixed test just read back. "zero", "repeat" and "cdm_z" are
/// deliberate repeats and stay untagged.
pub(super) fn tags_writes(pattern: &str) -> bool {
    pattern == "random" || pattern == "unique"
}

/// The buffer a request uses: reads land in the slot's read buffer, writes use the slot's own write source (or the shared
/// `cdm_z`/dedupe source when `use_z`). Reads must never target a write source, or a write after a read sends the bytes
/// the drive returned instead of the prepared data (the compress share and the random fill would be lost).
pub(super) fn request_buffer(s: &sys::Slot, rd: bool, use_z: bool, zptr: Option<*mut u8>) -> *mut u8 {
    if rd { s.rbuf } else if use_z { zptr.unwrap_or(s.own) } else { s.own }
}

/// Whether a request sends the shared source (`cdm_z`, or the dedupe share drawn per write). Only writes do.
pub(super) fn write_uses_shared(rd: bool, cdm_z: bool, rng: &mut Xor, dedupe_pct: u64) -> bool {
    !rd && (cdm_z || (dedupe_pct > 0 && rng.next() % 100 < dedupe_pct))
}

/// What a worker's write stream is made of, per row. `prepare` is the one per-request step: the worker's `prep` closure
/// calls it, and so does the dedupe test, so the test measures the code the worker runs.
pub(super) struct WriteStream {
    pub(super) cdm_z: bool,
    /// Whether the pattern tags its writes (`tags_writes`).
    pub(super) unique: bool,
    pub(super) dedupe_pct: u64,
    pub(super) worker: u32,
    /// Whether a tagged write also warms its source (`warm_source`): see `warms_source` for when.
    pub(super) warm: bool,
}

/// Warm tagged write sources only when several requests can overlap and no compress share is requested.
/// The row setting overrides the platform default.
pub(super) fn warms_source(unique: bool, qd: usize, compress_pct: Option<u32>, smallest: u64, setting: Option<bool>) -> bool {
    setting.unwrap_or_else(|| warms_by_default(cfg!(target_os = "linux"), smallest)) && unique && qd > 1 && compress_pct.unwrap_or(0) == 0
}

/// The smallest request that warms its source by default on Windows. At 1 MiB the touch raises the write rate there; at
/// 4 KiB with many workers the processor is already the limit and the touch lowers it.
const WARM_FROM_ON_WINDOWS: u64 = 1 << 20;

/// Whether writes warm their source when the row does not say (`warms_source`): on Linux io_uring always, on Windows only
/// when every request the worker sends is at least `WARM_FROM_ON_WINDOWS`.
fn warms_by_default(linux: bool, smallest: u64) -> bool {
    linux || smallest >= WARM_FROM_ON_WINDOWS
}

/// The smallest request a row sends: its block size, or the smallest line of its size mix.
pub(super) fn smallest_request(spec: &TestSpec) -> u64 {
    spec.size_mix.iter().flatten().map(|l| l.bs).min().unwrap_or(spec.bs)
}

/// Whether one worker of a row warms the sources of its writes. `spec` is what that worker runs: the row, or its stream.
/// At a dedupe share of 100% every write sends the shared buffer, so none is warmed.
pub(super) fn worker_warms(spec: &TestSpec, pattern: &str) -> bool {
    spec.read_pct < 100 && spec.dedupe_pct.unwrap_or(0) < 100 && warms_source(tags_writes(pattern), spec.qd.max(1) as usize, spec.compress_pct, smallest_request(spec), spec.warm_source)
}

/// What the result records: whether any worker of the row warmed. Each stream decides for itself, with its own block size
/// and depth, so a stream row is true when at least one of its writing streams warmed.
pub(super) fn row_warms(spec: &TestSpec, pattern: &str) -> bool {
    match &spec.streams {
        Some(streams) => streams.iter().any(|st| {
            let mut own = spec.clone();
            (own.bs, own.qd, own.read_pct, own.streams) = (st.bs, st.qd.max(1), st.read_pct, None);
            worker_warms(&own, pattern)
        }),
        None => worker_warms(spec, pattern),
    }
}

/// Touches every 64-byte line of a write source (an 8-byte XOR with a value drawn from the write's sequence number), so
/// the lines are in the CPU cache when the drive reads them. Each write's lines differ from the last write's, which also
/// keeps the units unique; the tag written after it still decides each unit's first 16 bytes.
pub(super) fn warm_source(b: &mut [u8], write_seq: u64) {
    let k = write_seq.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for line in b.as_chunks_mut::<64>().0 {
        let w = u64::from_le_bytes(line[..8].try_into().unwrap()) ^ k;
        line[..8].copy_from_slice(&w.to_le_bytes());
    }
}

impl WriteStream {
    /// Chooses the buffer for the next request on an idle slot and, for a tagged write, tags the slot's own source with
    /// this write's sequence number and offset. Returns whether the own source was tagged.
    pub(super) fn prepare(&self, s: &mut sys::Slot, rd: bool, off: u64, zptr: Option<*mut u8>, rng: &mut Xor, write_seq: &mut u64) -> bool {
        let use_z = write_uses_shared(rd, self.cdm_z, rng, self.dedupe_pct);
        s.buf = request_buffer(s, rd, use_z, zptr);
        if rd {
            return false;
        }
        *write_seq += 1;
        if !self.unique {
            return false;
        }
        // SAFETY: the slot is idle (not submitted, so no I/O uses its buffer), and `s.own` points to its own live buffer
        // of `s.len` bytes, owned by the worker's `bufs` for the whole worker.
        let b = unsafe { std::slice::from_raw_parts_mut(s.own, s.len as usize) };
        // A write that sends the shared buffer has no use for its own source in the cache.
        if self.warm && !use_z {
            warm_source(b, *write_seq - 1);
        }
        tag_block(b, self.worker, *write_seq - 1, off);
        true
    }
}

/// Outcome of a finished Linux request from the raw result `res` (bytes moved, or -errno) and the requested `len`:
/// anything but a full transfer is an error (EIO = 5 for a short one), so a short transfer is never counted as a full
/// request. Pure so it is tested on every platform (only the Linux engine calls it).
#[allow(dead_code)]
pub(super) fn transfer_outcome(res: i64, len: u64) -> Result<u32, u32> {
    if res < 0 {
        Err((-res) as u32)
    } else if res as u64 != len {
        Err(5)
    } else {
        Ok(res as u32)
    }
}

/// The I/O engine a run used, saved in the result: "sync" (blocking calls), "lookaside" (DiskSpd-style
/// completion loop), "iocp" (Windows completion ports), "io_uring" or "pread_fallback" (Linux, ring creation failed:
/// blocking pread/pwrite inside submit, so the effective queue depth is 1 per thread whatever was asked).
pub(super) fn engine_label(sync: bool, lookaside: bool, uring: Option<bool>) -> &'static str {
    if sync {
        "sync"
    } else if lookaside {
        if uring == Some(false) { "lookaside+pread_fallback" } else { "lookaside" }
    } else {
        match uring {
            None => "iocp",
            Some(true) => "io_uring",
            Some(false) => "pread_fallback",
        }
    }
}

/// The outcome of a finished request as text, on both OSes. A test build can fail a request that completed fine
/// (`fault_fires`), so the error-budget paths are exercised without a failing drive.
fn request_outcome(sh: &Shared, s: &sys::Slot) -> Result<(), String> {
    #[cfg(unix)]
    let done: Result<(), String> = sys::outcome(s).map(|_| ()).map_err(|code| format!("OS error code {code}"));
    #[cfg(windows)]
    let done: Result<(), String> = sys::outcome(s);
    if panic_fires(sh) {
        panic!("injected worker panic");
    }
    if done.is_ok() && fault_fires(sh) {
        return Err("injected test fault".into());
    }
    done
}

// Test builds: the fault plan a test sets on its own thread before the run. `run` builds the pass's `Shared` on that
// thread and copies the plan into it, so parallel tests never see each other's faults.
#[cfg(test)]
thread_local! {
    pub(super) static FAULT_PLAN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Test builds: every `n`-th flush fails (0 = never). Copied into the pass's `Shared` like `FAULT_PLAN`.
    pub(super) static FLUSH_FAULT_PLAN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// Test builds: the `n`-th completed request panics its worker thread (0 = never).
    pub(super) static PANIC_PLAN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Test builds: true for every `flush_fault_every`-th flush (0 = never).
#[cfg(test)]
pub(super) fn flush_fault_fires(sh: &Shared) -> bool {
    let every = sh.flush_fault_every;
    every != 0 && sh.flush_seen.fetch_add(1, Ordering::Relaxed) % every == every - 1
}

#[cfg(not(test))]
#[inline(always)]
pub(super) fn flush_fault_fires(_sh: &Shared) -> bool {
    false
}

/// Test builds: panics the worker on the `panic_every`-th completed request (the crash path the coordinator joins).
#[cfg(test)]
pub(super) fn panic_fires(sh: &Shared) -> bool {
    let every = sh.panic_every;
    every != 0 && sh.panic_seen.fetch_add(1, Ordering::Relaxed) % every == every - 1
}

#[cfg(not(test))]
#[inline(always)]
pub(super) fn panic_fires(_sh: &Shared) -> bool {
    false
}

/// A flush through the test fault switch: `Err` with a fixed code when the plan says this flush fails.
fn flush_port_checked(sh: &Shared, port: &sys::Port) -> Result<(), u32> {
    if flush_fault_fires(sh) {
        return Err(0xF1);
    }
    flush_port(port)
}

/// The blocking path's flush through the test fault switch.
fn flush_file_checked_faulted(sh: &Shared, f: &std::fs::File) -> std::io::Result<()> {
    if flush_fault_fires(sh) {
        return Err(std::io::Error::other("injected flush fault"));
    }
    flush_file_checked(f)
}

/// Test builds: true for every `fault_every`-th request that completed (0 = never).
#[cfg(test)]
pub(super) fn fault_fires(sh: &Shared) -> bool {
    let every = sh.fault_every;
    every != 0 && sh.fault_seen.fetch_add(1, Ordering::Relaxed) % every == every - 1
}

#[cfg(not(test))]
#[inline(always)]
pub(super) fn fault_fires(_sh: &Shared) -> bool {
    false
}

/// Whether a worker uses the blocking path: only with `sync_q1` and exactly one request in flight.
pub(super) fn use_sync(sync_q1: bool, qd: usize) -> bool {
    sync_q1 && qd == 1
}

/// Fresh data per write (refill_pct): each 8-byte word of `b` is replaced by a new random word with probability `pct`%.
/// Returns how many words were replaced. Draws come from the worker's refill stream only.
pub(super) fn refill_words(x: &mut Xor, b: &mut [u8], pct: u32) -> usize {
    let mut n = 0usize;
    for c in b.chunks_mut(8) {
        if x.next() % 100 < pct as u64 {
            let v = x.next().to_le_bytes();
            c.copy_from_slice(&v[..c.len()]);
            n += 1;
        }
    }
    n
}

/// Index of the size line for one request: the lines' shares (percent) are drawn from the worker's size stream. A share
/// total below 100 (rejected by `check_knobs`) would give the rest to the last line.
/// The block size of one blocking-path request and its size-mix line: the row's size when there is no mix.
pub(super) fn size_for(x: &mut Xor, lines: Option<&[(u64, u32)]>, bs: u64) -> (u64, usize) {
    match lines {
        Some(v) => {
            let i = pick_size(x, v);
            (v[i].0, i)
        }
        None => (bs, 0),
    }
}

/// Queued loops (QD>1, fio `bssplit`): sets an idle slot's request length to the size line drawn for it, before its tag
/// is written. The slot's buffer holds the row's block size, which `size_mix_refusal` makes the largest line, so every
/// line fits. No mix: the slot keeps the row's size.
#[cfg(test)]
pub(super) fn set_mix_len(s: &mut sys::Slot, x: &mut Xor, lines: Option<&[(u64, u32)]>) {
    if let Some(v) = lines {
        s.len = v[pick_size(x, v)].0 as u32;
    }
}

/// Counts one measured request of a mixed-size row against its size line. Lines have distinct sizes on the queued
/// loops (`size_mix_refusal`), so the request's length names its line.
pub(super) fn count_mix_line(acc: &mut WorkerAcc, lines: Option<&[(u64, u32)]>, len: u32) {
    if let Some(i) = lines.and_then(|v| v.iter().position(|l| l.0 == len as u64)) {
        if let Some(n) = acc.size_ops.get_mut(i) {
            *n += 1;
        }
    }
}

pub(super) fn pick_size(x: &mut Xor, lines: &[(u64, u32)]) -> usize {
    let r = x.next() % 100;
    let mut acc = 0u64;
    for (i, (_, pct)) in lines.iter().enumerate() {
        acc += *pct as u64;
        if r < acc {
            return i;
        }
    }
    lines.len().saturating_sub(1)
}

/// Why a refill cannot run with this write pattern, or None. Zero, repeat and cdm_z write one fixed content, so a fresh
/// word per write would change the pattern the row claims to send.
/// Whether a trim in the mix counts. One range was named; the OS must process it (FSCTL_FILE_LEVEL_TRIM reports how many).
/// A partial or empty answer is an I/O error for the row, never a counted trim.
pub(super) fn trim_mix_outcome(ranges_processed: Option<u32>) -> Result<(), String> {
    super::trim_prealloc::check_trim_processed(1, ranges_processed)
}

pub(super) fn refill_pattern_refusal(pattern: &str, refill_pct: Option<u32>) -> Option<&'static str> {
    if refill_pct.unwrap_or(0) == 0 {
        None
    } else if !tags_writes(pattern) {
        Some("refill needs the random or unique write pattern; zero, repeat and cdm_z send one fixed content")
    } else {
        None
    }
}

#[derive(Clone, Debug)]
pub(super) struct Opts {
    pub(super) unbuffered: bool,
    pub(super) write_through: bool,
    pub(super) pattern: String,
    /// The fsync time limit in seconds (`BenchConfig::flush_timeout_s`): None is the default, 0 waits without limit.
    pub(super) flush_timeout_s: Option<u64>,
    /// The test file `prepare` created; every worker's handle must be this file.
    pub(super) ident: Option<sys::FileIdent>,
    /// Raw physical disk `(disk_number, expected_serial)` when benchmarking a `PhysicalDriveN`.
    pub(super) physical: Option<(u32, String)>,
    /// Bytes left untouched at each end of a raw disk (RAW_EDGE_RESERVE; 0 for a PTS run on a just-purged drive).
    pub(super) raw_edge: u64,
    /// Raw target only: the run checked for volumes on the disk once, at its start (a run with any write locks them).
    /// The raw-read note `raw_read_volumes_unchecked` is a fact about the run, not about one test, so it follows this.
    pub(super) volumes_checked: bool,
    /// The run's error log (`error_log.rs`): every failed request of every pass is written to it. None = no folder was
    /// given (a row with an error budget is then refused before it runs).
    pub(super) error_log: Option<Arc<ErrorLog>>,
    /// Existing-file mode: the target is a file MapIO did not create. It was not filled, is never written unless the run
    /// said so, and is never deleted.
    pub(super) existing: bool,
    pub(super) affinity: Affinity,
    pub(super) affinity_start: u32,
    pub(super) affinity_list: Vec<u32>,
    /// The processor layout (read once per run, only when pinning).
    pub(super) topology: Option<Arc<Topology>>,
    pub(super) per_entry_stamp: bool,
    pub(super) sync_q1: bool,
    pub(super) tuning: Tuning,
    /// Worker buffer placement (resolved node, large pages, separation); the default keeps the heap allocation.
    pub(super) buffers: BufPlan,
    /// The host-set trace folder (`BenchConfig::trace_dir`); every trace name is resolved inside it.
    pub(super) trace_dir: Option<PathBuf>,
    /// Where each pass writes its full-resolution series file (`<pass>.bins.jsonl`): the host's telemetry folder once
    /// checked off the drive under test, or why there is none.
    pub(super) series_dir: Result<PathBuf, String>,
}

/// Writes the first byte of every 4 KiB page of a buffer, so the kernel supplies each page before the timed run. Used for
/// read buffers, which MapIO does not otherwise write before a read lands in them.
pub(super) fn first_write_each_page(buf: &mut [u8]) {
    for page in buf.chunks_mut(4096) {
        page[0] = 0;
    }
}

/// One worker buffer: MapIO's heap allocation (the default), or its own mapping for a placement plan (NUMA node, large
/// pages, separation). A mapping is released when the buffer is dropped, and never when the worker leaked it.
pub(super) struct Aligned {
    backing: Backing,
    off: usize,
    len: usize,
}
enum Backing {
    Heap(Vec<u8>),
    Mapped(sys::MappedBuf),
}
// SAFETY: a mapped buffer is owned by one worker and only used on that worker's thread; the pointers are not shared.
unsafe impl Send for Aligned {}
impl Aligned {
    pub(super) fn new(len: usize) -> Self {
        let raw = vec![0u8; len + ALIGN];
        let off = (ALIGN - (raw.as_ptr() as usize % ALIGN)) % ALIGN;
        Aligned { backing: Backing::Heap(raw), off, len }
    }
    /// A heap buffer, or an error when the allocator cannot provide it (no abort on exhaustion).
    pub(super) fn try_new(len: usize) -> Result<Self, String> {
        let total = len.checked_add(ALIGN).ok_or_else(|| format!("a {len} byte buffer is past the address range"))?;
        let mut raw: Vec<u8> = Vec::new();
        raw.try_reserve_exact(total).map_err(|e| format!("could not allocate a {len} byte buffer: {e}"))?;
        raw.resize(total, 0);
        let off = (ALIGN - (raw.as_ptr() as usize % ALIGN)) % ALIGN;
        Ok(Aligned { backing: Backing::Heap(raw), off, len })
    }
    /// A buffer mapped as `plan` says (see `sys::map_buffer`); the error names the failed call.
    pub(super) fn mapped(len: usize, plan: BufPlan) -> Result<Self, String> {
        Ok(Aligned { backing: Backing::Mapped(sys::map_buffer(plan, len)?), off: 0, len })
    }
    pub(super) fn slice(&mut self) -> &mut [u8] {
        match &mut self.backing {
            Backing::Heap(raw) => &mut raw[self.off..self.off + self.len],
            // SAFETY: `start..start+len` lies inside the mapping this buffer owns (`sys::map_buffer`), and the slice is
            // borrowed from `self` exclusively.
            Backing::Mapped(m) => unsafe { std::slice::from_raw_parts_mut(m.start, self.len) },
        }
    }
}
impl Drop for Aligned {
    fn drop(&mut self) {
        if let Backing::Mapped(m) = &self.backing {
            #[cfg(test)]
            UNMAPPED_BUFFERS.with(|c| c.set(c.get() + 1));
            sys::unmap_buffer(m);
        }
    }
}
// Mapped buffers released on this thread (tests only: the leak guard must keep a leaked worker's mappings).
#[cfg(test)]
thread_local! {
    pub(super) static UNMAPPED_BUFFERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `count` worker buffers of `len` bytes, placed as `plan` says. The default plan is the heap allocation.
pub(super) fn make_bufs(count: usize, len: usize, plan: BufPlan) -> Result<Vec<Aligned>, String> {
    (0..count).map(|_| if plan.is_default() { Aligned::try_new(len) } else { Aligned::mapped(len, plan) }).collect()
}

pub(super) struct Xor(pub(super) u64);
impl Xor {
    pub(super) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}
pub(super) fn seed() -> u64 {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
    (n ^ 0x9E37_79B9_7F4A_7C15).max(1)
}

/// Fill the whole file with incompressible data so reads are real reads.
#[cfg(test)]
pub(super) fn prepare(path: &Path, size: u64, o: &Opts, run_seed: u64, stop: &AtomicBool, traffic: &std::sync::Mutex<Traffic>, emit: &dyn Fn(BenchEvent)) -> Result<sys::FileIdent, String> {
    prepare_verified(path, size, o, run_seed, stop, traffic, emit, None)
}

/// `prepare`, and with `verify_run` (the run id) every 4 KiB unit of the fill carries a verify header (generation 0, the
/// setup worker), so a verified run can check the data it did not write itself.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_verified(path: &Path, size: u64, o: &Opts, run_seed: u64, stop: &AtomicBool, traffic: &std::sync::Mutex<Traffic>, emit: &dyn Fn(BenchEvent), verify_run: Option<(u64, verify::VerifyAlgo)>) -> Result<sys::FileIdent, String> {
    // The privilege is enabled BEFORE the file is opened: NTFS checks SeManageVolumePrivilege at open time, so an enable after
    // create_new fails SetFileValidData even in an elevated process. Only preallocation mode needs it.
    let privilege = if o.tuning.prealloc { sys::enable_manage_volume_privilege() } else { Ok(()) };
    let (f, id) = sys::create_new(path, o.unbuffered, o.write_through).map_err(|e| format!("Could not create the test file: {e}"))?;
    // The whole test file is sized before the fill (one allocation up front, not growth with each write). Default: the
    // logical size only (sparse on Linux). Preallocation mode allocates it: fallocate on Linux, and on Windows
    // SetFileValidData as well (needs SeManageVolumePrivilege). The fill below still writes every byte from 0 up.
    if o.tuning.prealloc {
        sys::preallocate(&f, size, privilege)?;
    } else {
        f.set_len(size).map_err(|e| format!("Could not size the test file: {e}"))?;
    }
    fill_range(&f, 0, size, o, run_seed, stop, traffic, emit, verify_run)?;
    Ok(id)
}

/// The run's test file when no row of the run reads or writes it (every row is a multi-file row, `run_file_unused`):
/// created and sized like `prepare_verified` (sparse, no preallocation), with nothing written. Filling it would write the
/// whole test size before any row even though no row uses it.
pub(super) fn create_unfilled(path: &Path, size: u64, o: &Opts) -> Result<sys::FileIdent, String> {
    let (f, id) = sys::create_new(path, o.unbuffered, o.write_through).map_err(|e| format!("Could not create the test file: {e}"))?;
    f.set_len(size).map_err(|e| format!("Could not size the test file: {e}"))?;
    Ok(id)
}

/// Writes the range [base, base + size) once in 4 MiB chunks with the run's data pattern, stamping every 4 KiB unit with the
/// prepared-fill verify header when `verify_run` is set. Used for the test file and, when verify is on, for a raw target
/// (the raw open and its gates are the caller's; this only writes through the handle it is given).
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub(super) fn fill_range(f: &std::fs::File, base: u64, size: u64, o: &Opts, run_seed: u64, stop: &AtomicBool, traffic: &std::sync::Mutex<Traffic>, emit: &dyn Fn(BenchEvent), verify_run: Option<(u64, verify::VerifyAlgo)>) -> Result<(), String> {
    let chunk = 4 << 20;
    let mut buf = Aligned::new(chunk);
    let mut x = Xor(mix_seed(run_seed, u64::MAX, 2));
    if o.pattern == "zero" {
        buf.slice().fill(0);
    } else if o.pattern == "repeat" {
        buf.slice().fill(0xA5);
    } else {
        for b in buf.slice().chunks_mut(8) {
            let v = x.next().to_le_bytes();
            b.copy_from_slice(&v[..b.len()]);
        }
    }
    let mut at = 0u64;
    let mut last = Instant::now();
    while at < size {
        if stop.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        let n = chunk.min((size - at) as usize);
        let s = buf.slice();
        // Every pattern except zero and repeat refreshes its data per chunk; "random" and "unique" also tag every 4 KiB unit.
        if o.pattern != "zero" && o.pattern != "repeat" {
            s[..8].copy_from_slice(&x.next().to_le_bytes());
        }
        if tags_writes(&o.pattern) {
            tag_block(&mut s[..n], u32::MAX, at / chunk as u64, base + at);
        }
        if let Some((run_id, algo)) = verify_run {
            stamp_request(&mut s[..n], base + at, Stamp { worker: verify::SETUP_WORKER, gen: 0, run_id, algo });
        }
        let wrote = sys::write_at(f, &s[..n], base + at).map_err(|e| format!("Write failed while preparing: {e}"))?;
        {
            let mut total = traffic.lock().unwrap_or_else(|e| e.into_inner());
            total.written += wrote as u64;
            total.prepared += wrote as u64;
        }
        if wrote != n {
            return Err(format!("Write failed while preparing: {wrote} of {n} bytes written."));
        }
        at += n as u64;
        if last.elapsed() > Duration::from_millis(200) {
            emit(BenchEvent::Prepare { pct: at as f64 / size as f64 * 100.0 });
            last = Instant::now();
        }
    }
    emit(BenchEvent::Prepare { pct: 100.0 });
    Ok(())
}

/// Flags every worker reads, on their own cache line so the counters other threads write never share it.
#[repr(align(128))]
pub(super) struct Flags {
    pub(super) stop: AtomicBool,
    pub(super) run: AtomicBool,
    pub(super) measure: AtomicBool,
    /// Nanoseconds after `Shared::base` when measuring began (bin 0 starts here).
    pub(super) measure_ns: AtomicU64,
    /// Nanoseconds after `Shared::base` when the main thread stopped the test (u64::MAX while running). Together with
    /// `measure_ns` it is the measured window that achieved queue depth is counted in.
    pub(super) stop_ns: AtomicU64,
}

/// One worker's published progress (measured requests and bytes), on its own cache line; only that worker writes it,
/// once per completion batch (per request on the blocking path).
#[repr(align(128))]
#[derive(Default)]
pub(super) struct Progress {
    pub(super) ops: AtomicU64,
    pub(super) bytes: AtomicU64,
    /// Every bin before this one is published to the shared bins (u64::MAX once the worker has ended). The main
    /// thread reads a bin only when every worker's horizon is past it, so a bin still pending in a worker is never
    /// read as empty.
    pub(super) bin: AtomicU64,
    /// Requests and bytes this worker completed while the ramp ran (before measuring began). They are in no bin, no
    /// histogram and no floor; the runner reads them to see whether the ramp's rate has settled (`ramp_total`). Written
    /// only during the ramp, once per completion.
    pub(super) ramp_ops: AtomicU64,
    pub(super) ramp_bytes: AtomicU64,
}

#[repr(align(128))]
pub(super) struct SeqCursor(pub(super) AtomicU64);

pub(super) use super::timeline::Bins;

/// A worker that already has requests must be able to reap them, even when no
/// credits remain. Never block while holding the completion queue.
fn take_credit(pool: &Option<AtomicU64>) -> bool {
    let Some(v) = pool else { return true; };
    let mut n = v.load(Ordering::Relaxed);
    while n > 0 {
        match v.compare_exchange_weak(n, n - 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(current) => n = current,
        }
    }
    false
}

fn give_credit(pool: &Option<AtomicU64>) {
    if let Some(v) = pool { v.fetch_add(1, Ordering::Relaxed); }
}

#[test]
fn consumer_shared_depth_and_exact_stalls() {
    let pool = Some(AtomicU64::new(3));
    assert!(take_credit(&pool) && take_credit(&pool) && take_credit(&pool));
    assert!(!take_credit(&pool));
    give_credit(&pool);
    assert!(take_credit(&pool) && !take_credit(&pool));
    let mut acc = WorkerAcc::new();
    let bins = Bins::new();
    for (us,read) in [(9999.0,true),(10_000.0,true),(50_001.0,true),(1_000_000.0,false)] {
        acc.record(0,us,None,us,read,4096,&bins);
    }
    assert_eq!(acc.stalls[0][0], (2,60_001.0));
    assert_eq!(acc.stalls[0][1], (1,50_001.0));
    assert_eq!(acc.stalls[0][2], (0,0.0));
    assert_eq!(acc.stalls[1][4], (1,1_000_000.0));
}

pub(super) struct Shared {
    pub(super) credits: Option<AtomicU64>,
    pub(super) flags: Flags,
    pub(super) next_seq: SeqCursor,
    pub(super) workers_done: AtomicU64,
    /// Workers whose port ran on pread/pwrite because its io_uring ring could not be created (Linux). A ring is built at
    /// the first request, so this is counted when a worker ends.
    pub(super) ring_fallback: AtomicU64,
    /// Windows passthrough: the IOCTL issue counts of every worker, summed as they end (`IssueStats`).
    #[allow(dead_code)] // built only on the Windows path; no Linux reader yet
    pub(super) pt_issue: std::sync::Mutex<super::nvme_passthrough::IssueStats>,
    /// Latest final-completion stamp of any worker, ns after `base` (0 = none). Ends the window in split mode.
    pub(super) last_done_ns: AtomicU64,
    /// Earliest final-completion stamp of any worker, ns after `base` (u64::MAX = none yet). The first-done figure.
    pub(super) first_done_ns: AtomicU64,
    pub(super) base: Instant,
    pub(super) bins: Bins,
    pub(super) progress: Vec<Progress>,
    /// Requests that failed, came back short or were refused. Any error fails the test: a result with failed I/O in
    /// it is not a measurement of the drive.
    pub(super) errors: AtomicU64,
    pub(super) first_error: std::sync::Mutex<Option<String>>,
    /// Error budget: failed requests this pass tolerates before it stops (0 = stop on the first).
    pub(super) error_budget: u64,
    /// The first fatal fault of the pass (a flush error, a crashed worker, an unreadable cycle counter). The error budget
    /// never tolerates these: the pass fails with this text, whatever the budget is.
    pub(super) fatal: std::sync::Mutex<Option<String>>,
    /// The newest failed requests of the pass (`RECENT_WINDOW` at most): the UI's window. Every one of them is also in
    /// the run's error log file (`error_log`), and the count stays exact in `errors`.
    pub(super) recent_failures: std::sync::Mutex<std::collections::VecDeque<FailedRequest>>,
    /// The run's error log, with this pass's row name and run-wide pass number for its records.
    pub(super) error_log: Option<(Arc<ErrorLog>, String, u64)>,
    /// Test builds: every `fault_every`-th completed request fails (0 = never); see `fault_fires`.
    #[cfg(test)]
    pub(super) fault_every: u64,
    #[cfg(test)]
    pub(super) fault_seen: AtomicU64,
    /// Test builds: every `flush_fault_every`-th flush fails, and the `panic_every`-th completed request panics.
    #[cfg(test)]
    pub(super) flush_fault_every: u64,
    #[cfg(test)]
    pub(super) flush_seen: AtomicU64,
    #[cfg(test)]
    pub(super) panic_every: u64,
    #[cfg(test)]
    pub(super) panic_seen: AtomicU64,
    /// A worker could not start as asked (for example Windows refused to pin it): the test fails with this.
    pub(super) setup: std::sync::Mutex<Option<String>>,
    /// Busy time of the pass: the union of in-flight intervals, counted inside the measured window.
    pub(super) busy: super::trace::BusyClock,
    /// Every submitted request of the pass, when the row records a trace.
    pub(super) record: Option<std::sync::Mutex<super::trace::RecordSink<std::fs::File>>>,
}

impl Shared {
    pub(super) fn setup_error(&self, what: String) {
        if let Ok(mut g) = self.setup.lock() {
            g.get_or_insert(what);
        }
        self.flags.stop.store(true, Ordering::Relaxed);
    }
    /// A request failed (never a flush or a setup fault). Within the error budget the pass goes on and the caller
    /// re-queues the request's slot (returns true). Past it the pass stops (returns false), as before any budget.
    pub(super) fn request_failed(&self, op: &str, offset: u64, os_error: String) -> bool {
        let n = self.errors.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 {
            if let Ok(mut g) = self.first_error.lock() {
                g.get_or_insert(format!("A {op} request at offset {offset} failed: {os_error}"));
            }
        }
        let failed = FailedRequest { op: op.into(), offset, os_error };
        // Every failure goes to the run's error log; one that cannot be written ends the pass (never a silent gap).
        if let Some((log, row, pass)) = &self.error_log {
            if let Err(e) = log.record(row, *pass, &failed) {
                self.io_error(format!("A failed {op} request at offset {offset} could not be written to the error log: {e}"));
                return false;
            }
        }
        push_recent(&mut self.recent_failures.lock().unwrap_or_else(|e| e.into_inner()), failed);
        let tolerated = n <= self.error_budget;
        if !tolerated {
            self.flags.stop.store(true, Ordering::Relaxed);
        }
        tolerated
    }
    /// A fatal fault: not a request error, so it is never counted against the error budget.
    pub(super) fn io_error(&self, what: String) {
        if let Ok(mut g) = self.fatal.lock() {
            g.get_or_insert(what);
        }
        self.flags.stop.store(true, Ordering::Relaxed);
    }
    /// Nanoseconds after `base`.
    /// Notes one submitted request for the recorded trace (no-op unless the row records).
    pub(super) fn note_submit(&self, t: Instant, rd: bool, off: u64, len: u64) {
        if let Some(r) = &self.record {
            let t_ns = self.ns(t);
            let dir = if rd { super::trace::TraceDir::Read } else { super::trace::TraceDir::Write };
            if let Ok(mut g) = r.lock() {
                g.op(t_ns, dir, off, len);
            }
        }
    }
    pub(super) fn ns(&self, t: Instant) -> u64 {
        t.saturating_duration_since(self.base).as_nanos() as u64
    }
    /// The measured window [measure start, stop] in ns after `base` (stop = u64::MAX while the test runs).
    pub(super) fn window(&self) -> (u64, u64) {
        (self.flags.measure_ns.load(Ordering::Acquire), self.flags.stop_ns.load(Ordering::Acquire))
    }
    /// The measured bin a completion stamped at `t` falls in.
    pub(super) fn bin_at(&self, t: Instant) -> usize {
        ((t.saturating_duration_since(self.base).as_nanos() as u64).saturating_sub(self.flags.measure_ns.load(Ordering::Relaxed)) / BIN_NS) as usize
    }
    /// Counts one completion of `bytes` for worker `tid` in the ramp tally, only while the ramp runs (measuring has not begun).
    /// A completion after the measured window closes is not a ramp completion: `measure` stays true then.
    #[inline]
    pub(super) fn note_ramp(&self, tid: usize, bytes: u64) {
        if !self.flags.measure.load(Ordering::Relaxed) {
            let p = &self.progress[tid];
            // One writer per `Progress` (its own worker), so a plain load and store is enough: no locked add per completion.
            p.ramp_ops.store(p.ramp_ops.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
            p.ramp_bytes.store(p.ramp_bytes.load(Ordering::Relaxed) + bytes, Ordering::Relaxed);
        }
    }
    /// (requests, bytes) every worker completed during the ramp so far.
    pub(super) fn ramp_total(&self) -> (u64, u64) {
        self.progress.iter().fold((0, 0), |(o, b), p| (o + p.ramp_ops.load(Ordering::Relaxed), b + p.ramp_bytes.load(Ordering::Relaxed)))
    }
    pub(super) fn progress_total(&self) -> (u64, u64) {
        self.progress.iter().fold((0, 0), |(o, b), p| (o + p.ops.load(Ordering::Relaxed), b + p.bytes.load(Ordering::Relaxed)))
    }
}

/// Worker-local accounting of measured completions (P4: nothing shared is written per request). The pending bin is
/// published to the shared bins when a completion falls in a later bin, when the worker sees time move on, and at the
/// end. A bin past the end of the shared bins goes into the last one.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct WorkerAcc {
    pub(super) stalls: [[(u64, f64);5];2],
    pub(super) cipher_ns: u64,
    /// Latency histogram, `PER_OCTAVE` buckets per octave.
    pub(super) hist: Vec<u64>,
    /// Submit-to-completion histogram when paced or using think_us.
    pub(super) submit_hist: Vec<u64>,
    pub(super) br: u64,
    pub(super) bw: u64,
    pub(super) or_: u64,
    pub(super) ow: u64,
    pub(super) max_us: f64,
    /// Sum of measured latency, µs (average latency).
    pub(super) sum_us: f64,
    pub(super) submit_max_us: f64,
    pub(super) submit_sum_us: f64,
    pub(super) submit_ops: u64,
    /// Submission attempts for arrivals whose scheduled due instants fall inside the measured interval.
    pub(super) arrivals_attempted: u64,
    /// Scheduled due instants in the measured interval, independent of whether QD left a slot available.
    pub(super) arrivals_scheduled: u64,
    /// Backend-accepted requests for arrivals in the measured due cohort.
    pub(super) arrivals_issued: u64,
    /// Issued arrivals whose intended timestamp preceded their actual submit stamp.
    pub(super) arrivals_late: u64,
    /// Scheduled arrivals skipped because their due time passed while no slot could be issued.
    pub(super) arrivals_missed: u64,
    /// Successful completions belonging to scheduled arrivals in the measured cohort (may finish after stop).
    pub(super) arrivals_completed: u64,
    /// Intended-time latency histogram for the measured arrival cohort, including drained post-stop completions.
    pub(super) arrival_latency_hist: Vec<u64>,
    pub(super) arrival_latency_sum_us: f64,
    pub(super) arrival_latency_max_us: f64,
    /// Failed paced I/O requests for arrivals in the measured due cohort.
    pub(super) pressure_failures: u64,
    /// Submit latency (slat: start to kernel accept) and device latency (clat: accept to completion), fio's split,
    /// for every measured request that the port accepted (`Slot::issued`). Counted only when the engine splits the
    /// request, so a sync row has none. `split_ops` is the count both sums cover.
    pub(super) split_ops: u64,
    pub(super) slat_sum_us: f64,
    pub(super) slat_max_us: f64,
    pub(super) clat_sum_us: f64,
    pub(super) clat_max_us: f64,
    /// Little's law numerator, µs: the part of each request's [submit, completion stamp] that lies inside the
    /// measured window [measure start, stop]. A request that straddles the start or is drained after the stop counts
    /// only its overlap, so busy / window <= requests in flight.
    pub(super) busy_us: f64,
    /// Host-held time (completion stamp to resubmit), clipped to the measured window the same way, µs.
    pub(super) hold_us: f64,
    /// TRIM in the mix (measured window only): trims done, their latency sum and maximum (µs), and the OS method.
    pub(super) trim_ops: u64,
    pub(super) trim_us_sum: f64,
    pub(super) trim_us_max: f64,
    pub(super) trim_method: &'static str,
    /// Reads in the window that touched a unit of the row's trimmed-block map (`trim_map`).
    pub(super) trim_read_hits: u64,
    /// Operations per size line of a size mix, in the measured window.
    pub(super) size_ops: Vec<u64>,
    pub(super) cur_bin: usize,
    pub(super) cur_bytes: u64,
    pub(super) cur_ops: u64,
    /// Latency samples and their Welford running mean and sum of squared deviations, µs (sample stddev = sqrt(m2/(n-1))).
    pub(super) lat_n: u64,
    pub(super) lat_mean: f64,
    pub(super) lat_m2: f64,
    /// Latency of the current bin's completions, coarse buckets and ns sum, published with the bin (`flush`).
    pub(super) pend: Vec<u64>,
    pub(super) pend_n: u64,
    pub(super) pend_ns: u64,
    /// The read part of `pend` and `pend_ns` (format 2: the read/write split of a mixed row's one-second latency; the
    /// write part is the rest).
    pub(super) pend_r: Vec<u64>,
    pub(super) pend_ns_r: u64,
    /// Format 2: latency of the reads and of the writes apart (`hist` above is both), for the read/write split of a
    /// mixed row.
    pub(super) dir_r: DirLat,
    pub(super) dir_w: DirLat,
    /// Format 2: slat and clat distributions (8-per-octave buckets, `SEC_BUCKETS`) of the split requests.
    pub(super) slat_hist: Vec<u64>,
    pub(super) clat_hist: Vec<u64>,
    /// Format 2: TRIM-in-the-mix latency distribution (8-per-octave buckets).
    pub(super) trim_hist: Vec<u64>,
    /// Read bytes and requests of the current bin (the rest of `cur_bytes` / `cur_ops` are writes).
    pub(super) cur_bytes_r: u64,
    pub(super) cur_ops_r: u64,
}

/// Latency of one direction of one worker: 64-per-octave histogram, sum, max and Welford state (count, mean, m2).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DirLat {
    pub(super) hist: Vec<u64>,
    pub(super) sum_us: f64,
    pub(super) max_us: f64,
    pub(super) welford: (u64, f64, f64),
}
impl DirLat {
    pub(super) fn new() -> DirLat {
        DirLat { hist: vec![0; LAT_BUCKETS], sum_us: 0.0, max_us: 0.0, welford: (0, 0.0, 0.0) }
    }
    #[inline]
    pub(super) fn add(&mut self, b: usize, lat_us: f64) {
        self.hist[b] += 1;
        self.sum_us += lat_us;
        if lat_us > self.max_us {
            self.max_us = lat_us;
        }
        let w = &mut self.welford;
        w.0 += 1;
        let delta = lat_us - w.1;
        w.1 += delta / w.0 as f64;
        w.2 += delta * (lat_us - w.1);
    }
    /// Adds another worker's direction into this one.
    pub(super) fn merge(&mut self, o: &DirLat) {
        for (a, b) in self.hist.iter_mut().zip(&o.hist) {
            *a += b;
        }
        self.sum_us += o.sum_us;
        self.max_us = self.max_us.max(o.max_us);
        self.welford = merge_welford(self.welford, o.welford);
    }
}
impl WorkerAcc {
    pub(super) fn new() -> WorkerAcc {
        WorkerAcc {
            stalls: [[(0,0.0);5];2],
            cipher_ns: 0,
            hist: vec![0; LAT_BUCKETS],
            submit_hist: vec![0; LAT_BUCKETS],
            br: 0,
            bw: 0,
            or_: 0,
            ow: 0,
            max_us: 0.0,
            sum_us: 0.0,
            submit_max_us: 0.0,
            submit_sum_us: 0.0,
            submit_ops: 0,
            arrivals_attempted: 0,
            arrivals_scheduled: 0,
            arrivals_issued: 0,
            arrivals_late: 0,
            arrivals_missed: 0,
            arrivals_completed: 0,
            arrival_latency_hist: vec![0; LAT_BUCKETS],
            arrival_latency_sum_us: 0.0,
            arrival_latency_max_us: 0.0,
            pressure_failures: 0,
            split_ops: 0,
            slat_sum_us: 0.0,
            slat_max_us: 0.0,
            clat_sum_us: 0.0,
            clat_max_us: 0.0,
            busy_us: 0.0,
            hold_us: 0.0,
            trim_ops: 0,
            trim_us_sum: 0.0,
            trim_us_max: 0.0,
            trim_method: "",
            trim_read_hits: 0,
            size_ops: Vec::new(),
            cur_bin: 0,
            cur_bytes: 0,
            cur_ops: 0,
            lat_n: 0,
            lat_mean: 0.0,
            lat_m2: 0.0,
            pend: vec![0; SEC_BUCKETS],
            pend_n: 0,
            pend_ns: 0,
            pend_r: vec![0; SEC_BUCKETS],
            pend_ns_r: 0,
            dir_r: DirLat::new(),
            dir_w: DirLat::new(),
            slat_hist: vec![0; SEC_BUCKETS],
            clat_hist: vec![0; SEC_BUCKETS],
            trim_hist: vec![0; SEC_BUCKETS],
            cur_bytes_r: 0,
            cur_ops_r: 0,
        }
    }
    /// One measured request's split: `slat_us` from its start to the accept, `clat_us` from the accept to completion.
    pub(super) fn record_split(&mut self, slat_us: f64, clat_us: f64) {
        self.split_ops += 1;
        self.slat_sum_us += slat_us;
        self.clat_sum_us += clat_us;
        self.slat_max_us = self.slat_max_us.max(slat_us);
        self.clat_max_us = self.clat_max_us.max(clat_us);
        self.slat_hist[coarse_bucket(slat_us)] += 1;
        self.clat_hist[coarse_bucket(clat_us)] += 1;
    }
    pub(super) fn record_arrival_latency(&mut self, latency_us: f64) {
        self.arrivals_completed += 1;
        self.arrival_latency_hist[lat_bucket(latency_us)] += 1;
        self.arrival_latency_sum_us += latency_us;
        self.arrival_latency_max_us = self.arrival_latency_max_us.max(latency_us);
    }
    /// One measured TRIM of the mix, `us` long, issued by `method`.
    pub(super) fn record_trim(&mut self, us: f64, method: &'static str) {
        self.trim_ops += 1;
        self.trim_us_sum += us;
        self.trim_us_max = self.trim_us_max.max(us);
        self.trim_method = method;
        self.trim_hist[coarse_bucket(us)] += 1;
    }
    /// One measured completion that fell in `bin`; `busy_us` is its overlap with the measured window.
    #[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
    pub(super) fn record(&mut self, bin: usize, lat_us: f64, submit_lat_us: Option<f64>, busy_us: f64, is_read: bool, bytes: u64, bins: &Bins) {
        self.advance(bin, bins);
        self.busy_us += busy_us;
        if lat_us >= 10_000.0 {
            for (counter, ms) in self.stalls[usize::from(!is_read)].iter_mut().zip([10,50,100,500,1000]) {
                if lat_us < f64::from(ms) * 1000.0 { break; }
                counter.0 += 1;
                counter.1 += lat_us;
            }
        }
        self.cur_bytes += bytes;
        self.cur_ops += 1;
        let b = lat_bucket(lat_us);
        self.hist[b] += 1;
        if is_read {
            self.cur_bytes_r += bytes;
            self.cur_ops_r += 1;
            self.dir_r.add(b, lat_us);
        } else {
            self.dir_w.add(b, lat_us);
        }
        let (cb, ns) = (coarse_bucket(lat_us), (lat_us * 1000.0).round() as u64);
        self.pend[cb] += 1;
        self.pend_n += 1;
        self.pend_ns += ns;
        if is_read {
            self.pend_r[cb] += 1;
            self.pend_ns_r += ns;
        }
        self.lat_n += 1;
        let delta = lat_us - self.lat_mean;
        self.lat_mean += delta / self.lat_n as f64;
        self.lat_m2 += delta * (lat_us - self.lat_mean);
        self.sum_us += lat_us;
        if lat_us > self.max_us {
            self.max_us = lat_us;
        }
        if let Some(s_us) = submit_lat_us {
            self.submit_hist[lat_bucket(s_us)] += 1;
            self.submit_sum_us += s_us;
            self.submit_ops += 1;
            if s_us > self.submit_max_us {
                self.submit_max_us = s_us;
            }
        }
        if is_read {
            self.br += bytes;
            self.or_ += 1;
        } else {
            self.bw += bytes;
            self.ow += 1;
        }
    }
    /// One measured completion counted without latency (`Stats::Lean`): its bin, requests and bytes only.
    pub(super) fn count(&mut self, bin: usize, is_read: bool, bytes: u64, bins: &Bins) {
        self.advance(bin, bins);
        self.cur_bytes += bytes;
        self.cur_ops += 1;
        if is_read {
            self.cur_bytes_r += bytes;
            self.cur_ops_r += 1;
        }
        if is_read {
            self.br += bytes;
            self.or_ += 1;
        } else {
            self.bw += bytes;
            self.ow += 1;
        }
    }
    /// Time has reached `bin`: publish the pending bin if it is an earlier one.
    pub(super) fn advance(&mut self, bin: usize, bins: &Bins) {
        if bin != self.cur_bin {
            self.flush(bins);
            self.cur_bin = bin;
        }
    }
    pub(super) fn flush(&mut self, bins: &Bins) {
        if self.cur_ops > 0 {
            bins.add_bin_rw(self.cur_bin, self.cur_bytes, self.cur_ops, self.cur_bytes_r, self.cur_ops_r);
        }
        // The latency of the same bin goes to its second. Pending latency always belongs to the current bin (`record`
        // advances to it first), so a bin's flush is the whole second's contribution from this worker up to here.
        if self.pend_n > 0 {
            bins.add_sec(self.cur_bin / BINS_PER_S as usize, &mut self.pend, self.pend_ns, &mut self.pend_r, self.pend_ns_r);
        }
        self.pend_n = 0;
        self.pend_ns = 0;
        self.pend_ns_r = 0;
        self.cur_bytes = 0;
        self.cur_ops = 0;
        self.cur_bytes_r = 0;
        self.cur_ops_r = 0;
    }
    pub(super) fn ops(&self) -> u64 {
        self.or_ + self.ow
    }
    pub(super) fn bytes(&self) -> u64 {
        self.br + self.bw
    }
}

/// What one worker thread hands back.
#[derive(Clone, Debug)]
pub(super) struct WorkerOut {
    pub(super) acc: WorkerAcc,
    /// Its own run time, s.
    pub(super) secs: f64,
    pub(super) traffic: Traffic,
    /// Placement and CPU time (queue-depth fields are filled by `build_result`).
    pub(super) info: WorkerInfo,
    /// Whether GetThreadTimes worked at both ends.
    pub(super) cpu_ok: bool,
    /// This worker's ring was closed without proof that every request completed, so its I/O memory was leaked.
    pub(super) leaked: bool,
}

/// Placement samples of one worker: distinct CPUs and changes between samples.
#[derive(Clone, Debug, Default)]
pub(super) struct Placement {
    pub(super) cpus: Vec<Cpu>,
    pub(super) last: Option<Cpu>,
    pub(super) migrations: u64,
}
impl Placement {
    pub(super) fn seen(&mut self, c: Cpu) {
        if self.last.is_some_and(|l| l != c) {
            self.migrations += 1;
        }
        self.last = Some(c);
        if let Err(i) = self.cpus.binary_search(&c) {
            self.cpus.insert(i, c);
        }
    }
}

/// How a worker reaches the test file.
#[allow(clippy::large_enum_variant)] // boxing the large variant is a design change, left for its own change
pub(super) enum Io {
    /// Overlapped I/O on a completion port (`qd` requests in flight).
    Port(sys::Port),
    /// Blocking positional I/O, one request at a time (`sync_q1`).
    Sync(std::fs::File),
}

/// Arrival pattern of a rate cap: fixed interval (1 / rate) or Poisson (exponential gaps with the same mean).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Arrival {
    Fixed,
    Poisson,
}
impl Arrival {
    /// `None` and "fixed" are the fixed interval; "poisson" (any case) is Poisson. Anything else is refused earlier by
    /// `check_knobs`, so it never reaches the pacer.
    pub(super) fn parse(s: Option<&str>) -> Arrival {
        match s.map(str::trim) {
            Some(v) if v.eq_ignore_ascii_case("poisson") => Arrival::Poisson,
            _ => Arrival::Fixed,
        }
    }
}

/// One exponential gap with mean `mean_ns`, from the worker's own RNG: -ln(U) * mean with U uniform in (0, 1].
/// Gaps are whole nanoseconds, at least 1.
pub(super) fn poisson_gap_ns(x: &mut Xor, mean_ns: f64) -> u128 {
    // (0, 1]: the top 53 bits plus one, over 2^53.
    let u = ((x.next() >> 11) as f64 + 1.0) * (1.0 / 9_007_199_254_740_992.0);
    let gap = -u.ln() * mean_ns;
    (gap as u128).max(1)
}

pub(super) struct Pacer {
    pub(super) w_start: Instant,
    pub(super) pace_ns_per_io: u128,
    pub(super) think_dur: Option<Duration>,
    pub(super) io_count: u128,
    /// Replay schedule: when set, each submission is due at its trace time, not at the rate cap.
    pub(super) replay: Option<ReplayHandle>,
    arrival: Arrival,
    rng: Xor,
    /// Scheduled offset (ns after `w_start`) of the last committed arrival.
    sched_ns: u128,
    /// Gap from `sched_ns` to the next arrival. Drawn once per arrival, so `peek_due` stays a pure read.
    next_gap_ns: u128,
}
impl Pacer {
    #[cfg(test)]
    pub(super) fn new(w_start: Instant, rate_iops: Option<u64>, rate_mbps: Option<f64>, bs: u64, threads: u32, think_us: Option<u64>) -> Self {
        Self::with_arrival(w_start, rate_iops, rate_mbps, bs, threads, think_us, Arrival::Fixed, 0)
    }
    /// `seed` drives the Poisson gaps only; the fixed interval never draws.
    #[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
    pub(super) fn with_arrival(w_start: Instant, rate_iops: Option<u64>, rate_mbps: Option<f64>, bs: u64, threads: u32, think_us: Option<u64>, arrival: Arrival, seed: u64) -> Self {
        let pace_ns_per_io = {
            let iops_cap = rate_iops.map(|r| r as f64 / threads.max(1) as f64);
            let mbps_cap = rate_mbps.map(|m| (m * 1e6 / bs as f64) / threads.max(1) as f64);
            match (iops_cap, mbps_cap) {
                (Some(a), Some(b)) => (1e9 / a.min(b)) as u128,
                (Some(a), None) | (None, Some(a)) => (1e9 / a) as u128,
                (None, None) => 0,
            }
        };
        let think_dur = think_us.filter(|&t| t > 0).map(Duration::from_micros);
        // The xorshift state must not be zero; every other seed is used as given (distinct seeds stay distinct).
        let mut rng = Xor(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed });
        let next_gap_ns = if pace_ns_per_io == 0 {
            0
        } else {
            match arrival {
                Arrival::Fixed => pace_ns_per_io,
                Arrival::Poisson => poisson_gap_ns(&mut rng, pace_ns_per_io as f64),
            }
        };
        Self { w_start, pace_ns_per_io, think_dur, io_count: 0, replay: None, arrival, rng, sched_ns: 0, next_gap_ns }
    }
    pub(super) fn peek_due(&self, slot_ready_at: Option<Instant>) -> Option<Instant> {
        if let Some(rp) = &self.replay {
            // An untimed (v2) request has no intended time: None, so its latency runs from its own submit.
            if !rp.lock().map(|c| c.timed()).unwrap_or(false) {
                return None;
            }
            return rp.lock().ok().and_then(|mut c| c.peek()).map(|(_, d)| self.w_start + Duration::from_nanos(d));
        }
        match (self.pace_ns_per_io > 0, slot_ready_at) {
            (true, Some(ready)) if self.think_dur.is_some() => self.next_due().map(|t| t.max(ready)),
            (true, _) => self.next_due(),
            (false, ready) => ready,
        }
    }
    /// Commit the arrival at the current due time, dropping later arrivals already past when this slot is issued.
    /// Returns the number of due arrivals missed while the queue had no ready slot.
    pub(super) fn commit(&mut self, issued_at: Instant, cohort_start: Instant) -> (u64, u64) {
        if self.replay.is_some() {
            // The cursor moves when the worker takes the op (`pick`).
            return (0, 0);
        }
        if self.pace_ns_per_io > 0 {
            let mut scheduled = u64::from(self.next_due().is_some_and(|due| due >= cohort_start));
            self.io_count += 1;
            self.sched_ns += self.next_gap_ns;
            self.next_gap_ns = match self.arrival {
                Arrival::Fixed => self.pace_ns_per_io,
                Arrival::Poisson => poisson_gap_ns(&mut self.rng, self.pace_ns_per_io as f64),
            };
            if matches!(self.arrival, Arrival::Fixed) {
                // Missed arrivals end strictly before the actual issue time.
                let gap = self.pace_ns_per_io;
                let last = issued_at.saturating_duration_since(self.w_start).as_nanos().saturating_sub(1) / gap;
                let first = self.sched_ns / gap + 1;
                let cohort = cohort_start.saturating_duration_since(self.w_start).as_nanos().div_ceil(gap);
                self.sched_ns = self.sched_ns.max(last * gap);
                let missed = (last + 1).saturating_sub(first);
                let counted = (last + 1).saturating_sub(first.max(cohort));
                return (missed as u64, scheduled + counted as u64);
            }
            let mut missed = 0;
            while self.next_due().is_some_and(|due| due < issued_at) {
                missed += 1;
                scheduled += u64::from(self.next_due().is_some_and(|due| due >= cohort_start));
                self.sched_ns += self.next_gap_ns;
                self.next_gap_ns = match self.arrival {
                    Arrival::Fixed => self.pace_ns_per_io,
                    Arrival::Poisson => poisson_gap_ns(&mut self.rng, self.pace_ns_per_io as f64),
                };
            }
            return (missed, scheduled);
        }
        (0, 0)
    }
    fn next_due(&self) -> Option<Instant> {
        if self.pace_ns_per_io == 0 { return None; }
        self.w_start.checked_add(Duration::from_nanos(u64::try_from(self.sched_ns.checked_add(self.next_gap_ns)?).ok()?))
    }
    /// Counts the remaining scheduled arrivals in the pass cohort after workers have drained post-stop I/O.
    pub(super) fn finish_window(&mut self, cohort_start: Instant, stop: Instant) -> u64 {
        if self.replay.is_some() || self.pace_ns_per_io == 0 { return 0; }
        if matches!(self.arrival, Arrival::Fixed) {
            let gap = self.pace_ns_per_io;
            let end = stop.saturating_duration_since(self.w_start).as_nanos() / gap;
            let start = cohort_start.saturating_duration_since(self.w_start).as_nanos().div_ceil(gap);
            let first = (self.sched_ns / gap + 1).max(start);
            self.sched_ns = self.sched_ns.max(end * gap);
            return (end + 1).saturating_sub(first) as u64;
        }
        let mut scheduled = 0;
        while self.next_due().is_some_and(|due| due <= stop) {
            if self.next_due().is_some_and(|due| due >= cohort_start) { scheduled += 1; }
            self.sched_ns += self.next_gap_ns;
            self.next_gap_ns = match self.arrival {
                Arrival::Fixed => self.pace_ns_per_io,
                Arrival::Poisson => poisson_gap_ns(&mut self.rng, self.pace_ns_per_io as f64),
            };
        }
        scheduled
    }
    pub(super) fn next_think_ready(&self, completed_at: Instant) -> Option<Instant> {
        self.think_dur.map(|d| completed_at + d)
    }
}

pub(super) struct WorkerArgs {
    pub(super) independent_seq: bool,
    pub(super) tid: u32,
    pub(super) sh: Arc<Shared>,
    pub(super) traffic_total: Arc<std::sync::Mutex<Traffic>>,
    pub(super) spec: TestSpec,
    pub(super) pattern: String,
    pub(super) per_entry_stamp: bool,
    pub(super) io: Io,
    pub(super) bs: u64,
    pub(super) qd: usize,
    pub(super) size: u64,
    pub(super) raw_base: u64,
    pub(super) threads: u32,
    pub(super) per_worker_bytes: Option<u64>,
    pub(super) seed: u64,
    pub(super) pin: Option<Cpu>,
    pub(super) tuning: Tuning,
    /// Data verification for this test (None = off): stamps writes and checks reads.
    pub(super) verify: Option<Arc<VerifyCtx>>,
    /// How this worker's buffers are placed (node, large pages, separation); the default is the heap allocation.
    pub(super) buf: BufPlan,
    /// The NUMA node and performance class of the pinned CPU, from the layout (recorded in WorkerInfo).
    pub(super) numa_node: Option<u16>,
    pub(super) perf_class: Option<u32>,
    pub(super) replay: Option<ReplayHandle>,
    /// The row's trimmed-block map, when it trims in the mix and reads (shared by the row's workers and passes).
    pub(super) trim_map: Option<Arc<super::trim_map::TrimMap>>,
}

/// The replay cursor a worker reads its ops from (one worker: a replay runs on one thread). Shared with the pacer, which
/// peeks at the next op's due time, and kept by the runner, which reads its error after the row.
pub(super) type ReplayHandle = std::sync::Arc<std::sync::Mutex<super::trace::ReplayCursor>>;

/// One worker thread: pins itself if asked, fills its buffers, waits for the start, then keeps its requests going
/// until the stop flag, an error or its byte quota. Latency is stamped once per completion batch (or per entry with
/// `per_entry_stamp`, or around the blocking call); a flush test (FlushFileBuffers after every write) times the
/// write plus its flush, as before.
pub(super) fn worker(a: WorkerArgs) -> WorkerOut {
    let WorkerArgs { tid, independent_seq, sh, traffic_total, spec, pattern, per_entry_stamp, io: io_arg, bs, qd, size, raw_base, threads, per_worker_bytes, seed, pin, tuning, verify, buf, numa_node, perf_class, replay, trim_map } = a;
    // N1/N3: `io` (the port, which drains its ring when dropped) is re-bound after the I/O memory below, so on every exit
    // (return or panic) the port is dropped FIRST and the buffers after it. This port's own leak handle decides whether
    // the buffers may be freed at all.
    let leak = leak_handle(&io_arg);
    // Tells the run (through the traffic totals, which every exit path reaches, panics too) that this worker leaked.
    let leak_sink = traffic_total.clone();
    let _report_leak = ReportLeak { total: &leak_sink, leak: leak.clone() };
    let x0 = (seed ^ ((tid as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))).max(1);
    let mut info = WorkerInfo { pinned: pin, numa_node, perf_class, qd: qd as u32, seed: x0, ..Default::default() };
    let mut traffic = WorkerTraffic { local: Traffic::default(), total: traffic_total };
    let mut acc = WorkerAcc::new();
    let mut cipher = match spec.cipher.map(super::cipher_bench::Transform::new).transpose() {
        Ok(c) => c,
        Err(e) => {
            sh.setup_error(e.into());
            sh.progress[tid as usize].bin.store(u64::MAX, Ordering::Release);
            return WorkerOut { acc, secs: 0.0, traffic: traffic.local, info, cpu_ok: false, leaked: false };
        }
    };
    if let Some(c) = pin {
        if let Err(e) = sys::pin_current_thread(c) {
            sh.setup_error(e);
            sh.progress[tid as usize].bin.store(u64::MAX, Ordering::Release);
            return WorkerOut { acc, secs: 0.0, traffic: traffic.local, info, cpu_ok: false, leaked: false };
        }
    }
    let _ = sys::full_speed_current_thread();
    if let Some(level) = tuning.priority.level() {
        if let Err(e) = sys::set_thread_priority(level) {
            sh.setup_error(e);
            sh.progress[tid as usize].bin.store(u64::MAX, Ordering::Release);
            return WorkerOut { acc, secs: 0.0, traffic: traffic.local, info, cpu_ok: false, leaked: false };
        }
    }
    let lean = tuning.stats == Stats::Lean;
    let batch_clock = tuning.clock == Clock::Batch;
    let group = pin.map_or_else(sys::current_group, |c| c.group);
    let mut x = Xor(x0);
    for _ in 0..4 {
        x.next();
    }
    let fill_random = |x: &mut Xor, b: &mut [u8]| {
        for c in b.chunks_mut(8) {
            let v = x.next().to_le_bytes();
            c.copy_from_slice(&v[..c.len()]);
        }
    };
    // One aligned buffer per request in flight; "cdm_z" or `dedupe_pct` adds one shared write source.
    // A placement that cannot be had (no node, no large pages, a refused mapping) fails this worker with its reason, before any I/O.
    #[allow(clippy::result_large_err)] // the error is returned whole to the caller; boxing it is a design change
    let placed = |made: Result<Vec<Aligned>, String>| -> Result<Vec<Aligned>, WorkerOut> {
        made.map_err(|e| {
            sh.setup_error(e);
            sh.progress[tid as usize].bin.store(u64::MAX, Ordering::Release);
            WorkerOut { acc: WorkerAcc::new(), secs: 0.0, traffic: Traffic::default(), info: WorkerInfo { pinned: pin, qd: qd as u32, seed: x0, ..Default::default() }, cpu_ok: false, leaked: false }
        })
    };
    let mut bufs = match placed(make_bufs(qd, bs as usize, buf)) {
        Ok(v) => IoMem::new(v, leak.clone()),
        Err(out) => return out,
    };
    for b in bufs.iter_mut() {
        match pattern.as_str() {
            "zero" => b.slice().fill(0),
            "repeat" => b.slice().fill(0xA5),
            _ => fill_random(&mut x, b.slice()),
        }
        if let Some(cp) = spec.compress_pct {
            apply_compress_pct(b.slice(), cp);
        }
    }
    let dedupe_pct = spec.dedupe_pct.unwrap_or(0).min(100);
    let zpart = if pattern == "cdm_z" || dedupe_pct > 0 {
        let mut z = match placed(make_bufs(1, bs as usize, buf)) {
            Ok(mut v) => v.remove(0),
            Err(out) => return out,
        };
        fill_random(&mut x, z.slice());
        if let Some(cp) = spec.compress_pct {
            apply_compress_pct(z.slice(), cp);
        }
        Some(z)
    } else {
        None
    };
    let mut zbuf = IoMem::new(zpart, leak.clone());
    let zptr: Option<*mut u8> = zbuf.as_mut().map(|z| z.slice().as_mut_ptr());
    let unique = tags_writes(&pattern);
    // A mixed row (reads and writes) gets one read buffer per request in flight, so a read never lands on the buffer a write
    // sends. An all-read or all-write row has no such conflict and keeps the slot's own buffer for its reads.
    let rbuf_list = if spec.read_pct > 0 && spec.read_pct < 100 {
        match placed(make_bufs(qd, bs as usize, buf)) {
            Ok(v) => v,
            Err(out) => return out,
        }
    } else {
        Vec::new()
    };
    let mut rbufs = IoMem::new(rbuf_list, leak.clone());
    // The read buffers are written once before the run, like the write buffers: otherwise each page's first fault would land
    // inside a measured read on a mixed row (the read is the first write to them).
    for r in rbufs.iter_mut() {
        first_write_each_page(r.slice());
    }
    let mut slots = IoMem::new(bufs.iter_mut().enumerate().map(|(i, b)| {
        let mut s = sys::Slot::new(b.slice().as_mut_ptr(), u32::try_from(bs).unwrap_or(0));
        if let Some(r) = rbufs.get_mut(i) {
            s.rbuf = r.slice().as_mut_ptr();
        }
        s
    }).collect::<Vec<Box<sys::Slot>>>(), leak.clone());
    let io = io_arg;
    if let (Io::Port(p), true) = (&io, spec.disable_slat) {
        p.set_accept_stamp(false);
    }
    let polled = matches!(tuning.poll, PollMode::Iopoll | PollMode::Sqpoll);
    if tuning.registered || polled {
        // Every buffer a request can use (own, read and shared write source) is registered before the first request, so
        // a request names it by index. The port's polling setup is applied here too. A setup that cannot be built
        // refuses the worker with the reason.
        let mut regions: Vec<(usize, u32)> = Vec::new();
        if tuning.registered {
            for s in slots.iter() {
                for p in [s.buf, s.own, s.rbuf] {
                    regions.push((p as usize, bs as u32));
                }
            }
            if let Some(z) = zptr {
                regions.push((z as usize, bs as u32));
            }
            regions.sort_unstable();
            regions.dedup();
        }
        if let Io::Port(p) = &io {
            if let Err(e) = sys::configure_io(p, &regions, tuning.poll, qd as u32) {
                sh.setup_error(e);
                sh.progress[tid as usize].bin.store(u64::MAX, Ordering::Release);
                return WorkerOut { acc, secs: 0.0, traffic: traffic.local, info, cpu_ok: false, leaked: leak.load(Ordering::SeqCst) };
            }
        }
    }
    while !sh.flags.run.load(Ordering::Acquire) {
        if sh.flags.stop.load(Ordering::Relaxed) {
            sh.progress[tid as usize].bin.store(u64::MAX, Ordering::Release);
            return WorkerOut { acc, secs: 0.0, traffic: traffic.local, info, cpu_ok: false, leaked: leak.load(Ordering::SeqCst) };
        }
        std::thread::yield_now();
    }
    let cpu0 = sys::thread_times();
    let cyc0 = if tuning.cycles { sys::thread_cycles() } else { None };
    let w_start = Instant::now();
    let (base_off, step, slots_n) = active_range(size, bs, spec.offset_mb, spec.range_mb, spec.align);
    // CBW rows (Table 13-2) draw a byte offset over the active range, which the slots reach as `(slots_n - 1) * step + bs`.
    let cbw_row = is_cbw_dist(spec.dist.as_deref());
    let cbw_range = (slots_n - 1) * step + bs;
    let mut locality = Locality::new(spec.dist.as_deref(), slots_n, step, seed ^ (tid as u64).rotate_left(25));
    let paired = spec.dist.as_deref() == Some("paired-copy");
    let mut copy_turn = 0u64;
    // The drive's logical sector (`TestSpec::logical_sector`, set by the PTS plan); 0 = a row that is not CBW, aligned to 512.
    let cbw_sector = if spec.logical_sector == 0 { 512 } else { spec.logical_sector };
    let mut local_slot = if (independent_seq || per_worker_bytes.is_some()) && spec.file_count.unwrap_or(1) == 1 { ((tid as u64) * (slots_n / threads as u64).max(1)) % slots_n } else { 0 };
    let mut norepeat = spec.no_repeat.then(|| NoRepeatMap::new(slots_n, seed.wrapping_add((tid as u64) * 0x9E37_79B9_7F4A_7C15)));
    let mut submitted = 0u64;
    let mut write_seq = 0u64;
    // The Poisson gaps have their own RNG stream, so turning arrivals on never moves the offsets or the data.
    let arrival_seed = seed ^ ((tid as u64) + 1).wrapping_mul(0xA24B_AED4_963E_E407) ^ 0x5EED_A221;
    // Refill: its own stream, so a refilled row keeps the same offsets as the same row without refill.
    let refill_pct = spec.refill_pct.filter(|p| *p > 0).map(|p| p.min(100));
    let mut rng_refill = Xor((seed ^ ((tid as u64) + 1).wrapping_mul(0x2F0B_3A49_C1D7_E5A3) ^ 0x7EF1_11A5).max(1));
    // TRIM in the mix: its own stream, so a row with trims keeps the offsets and data of the same row without them.
    let trim_mix_pct = spec.trim_mix_pct.filter(|p| *p > 0).map(|p| p.min(100));
    // Size mix, burst and delay: their own size stream; the burst counter counts requests on this worker.
    let size_lines: Option<Vec<(u64, u32)>> = spec.size_mix.as_ref().map(|v| v.iter().map(|l| (l.bs, l.pct)).collect());
    let mut rng_size = Xor((seed ^ ((tid as u64) + 1).wrapping_mul(0x13198A2E_03707344) ^ 0x243F_6A88).max(1));
    let burst_n = spec.burst.filter(|n| *n > 0).map(u64::from);
    let burst_delay = spec.burst_delay_us.filter(|d| *d > 0).map(Duration::from_micros);
    let mut burst_count = 0u64;
    let mut rng_trim = Xor((seed ^ ((tid as u64) + 1).wrapping_mul(0x6A09_E667_F3BC_C908) ^ 0x3C6E_F372).max(1));
    let mut pacer = Pacer::with_arrival(w_start, spec.rate_iops, spec.rate_mbps, bs, threads, spec.think_us, Arrival::parse(spec.arrival.as_deref()), arrival_seed);
    pacer.replay = replay.clone();
    let fsync_n = if spec.flush { 1 } else { spec.fsync_every.unwrap_or(0) };
    // `size` is the request's size: only a CBW row's offset depends on it (it is drawn before the offset, see `draw`).
    let mut pick_slot = |x: &mut Xor, sh: &Shared, size: u64| -> (u64, bool) {
        if let Some(rp) = replay.as_ref() {
            // Replay: the next traced request, at its own offset and direction, read from the trace as it runs.
            // `quota_left` peeked it first, so it is there unless the trace failed in between: then the row fails with
            // the cursor's error and this one request reads the first block (never a write).
            let op = rp.lock().ok().and_then(|mut c| c.take());
            return match op {
                Some(op) => (raw_base + op.offset, op.dir == super::trace::TraceDir::Read),
                None => {
                    sh.io_error("The replay trace ended or failed before its checked length".into());
                    (raw_base, true)
                }
            };
        }
        // A blocking read owns the only slot until it completes. The next turn
        // writes that same buffer into the disjoint second half of the test file.
        if paired {
            let half = slots_n / 2;
            if half == 0 {
                sh.io_error("Missing copy destination".into());
                return (u64::MAX, true);
            }
            let read = copy_turn % 2 == 0;
            let slot = copy_turn / 2 + if read { 0 } else { half };
            copy_turn = (copy_turn + 1) % (2 * half);
            return (raw_base + base_off + slot * step, read);
        }
        let rel = if (per_worker_bytes.is_some() || independent_seq) && spec.seq {
            let s = local_slot;
            local_slot = (local_slot + 1) % slots_n;
            s * step
        } else if spec.seq {
            (sh.next_seq.0.fetch_add(1, Ordering::Relaxed) % slots_n) * step
        } else if let Some(ref mut nr) = norepeat {
            nr.next() * step
        } else if cbw_row {
            // A byte offset aligned to this request's size (Table 13-2), not a slot.
            cbw_byte_offset(x, cbw_range, size, cbw_sector)
        } else if let Some(pattern) = &mut locality {
            pattern.next(x) * step
        } else if spec.dist.is_some() {
            pick_dist(x, slots_n, spec.dist.as_deref()) * step
        } else {
            below(x.next(), slots_n) * step
        };
        let is_read = spec.read_pct >= 100 || (spec.read_pct > 0 && (x.next() % 100) < spec.read_pct as u64);
        (raw_base + base_off + rel, is_read)
    };
    // With verify, a write takes its blocks before it is sent: a block with a write in flight is drawn again (the map then
    // holds the last write to land). Without verify nothing is claimed and the draw is the one above.
    let mut pending = std::collections::HashMap::new();
    if verify.is_some() && pending.try_reserve(qd).is_err() {
        sh.io_error("Cannot allocate verification claims".into());
    }
    let claims = PendingWrites { ctx: verify.as_deref(), pending: std::cell::RefCell::new(pending) };
    let mut pick = |x: &mut Xor, sh: &Shared, size: u64| -> (u64, bool) {
        let mut tries = 0u64;
        loop {
            let (off, rd) = pick_slot(x, sh, size);
            if rd || claims.acquire(off, size) {
                return (off, rd);
            }
            tries += 1;
            if tries == 100_000 {
                sh.io_error(format!("Verify could not find a free block for a write at offset {off} after {tries} draws."));
                return (u64::MAX, rd);
            }
        }
    };
    // One request's offset, direction, size and size-line index, in the order its row draws them. A CBW row draws the size
    // line first (from the size stream), because its offset is aligned to that size; every other row draws the offset, then
    // the size line, exactly as before.
    let mut draw = |x: &mut Xor, sh: &Shared, rng_size: &mut Xor| -> (u64, bool, u64, usize) {
        if cbw_row {
            let (rlen, li) = size_for(rng_size, size_lines.as_deref(), bs);
            let (o, r) = pick(x, sh, rlen);
            (o, r, rlen, li)
        } else {
            let (o, r) = pick(x, sh, bs);
            let (rlen, li) = size_for(rng_size, size_lines.as_deref(), bs);
            (o, r, rlen, li)
        }
    };
    // Gets an idle slot ready for its next request: the buffer to use, and the "unique" tag for a write.
    let mut rng_dedupe = Xor(seed ^ ((tid as u64) + 1).wrapping_mul(0x517cc1b727220a95));
    let mut sync_writes = 0u64;
    let mut flush_count = 0u64;
    let stream = WriteStream { cdm_z: pattern == "cdm_z", unique, dedupe_pct: dedupe_pct as u64, worker: tid, warm: worker_warms(&spec, &pattern) };
    // With verify on, reads are checked on this worker's own checker thread (see `ReadChecker`); it is drained before the
    // worker reports its totals, outside the measured window.
    let mut checker = match verify.as_ref().map(|v| ReadChecker::spawn(v.clone())) {
        Some(Ok(c)) => Some(c),
        Some(Err(e)) => {
            sh.setup_error(e);
            sh.progress[tid as usize].bin.store(u64::MAX, Ordering::Release);
            return WorkerOut { acc, secs: 0.0, traffic: traffic.local, info, cpu_ok: false, leaked: leak.load(Ordering::SeqCst) };
        }
        None => None,
    };
    let verify_w = verify.clone();
    let mut prep = |s: &mut sys::Slot, rd: bool, off: u64| {
        if !request_fits(off, u64::from(s.len), raw_base, size) {
            sh.io_error(format!("Request at {off} exceeds target range or has no verification claim"));
            s.len = 0;
            return;
        }
        if paired {
            s.buf = s.own;
        } else {
            stream.prepare(s, rd, off, zptr, &mut rng_dedupe, &mut write_seq);
        }
        s.off = off;
        s.is_read = rd;
        s.gen = if rd { 0 } else { write_seq };
        if let (Some(v), false) = (verify_w.as_deref(), rd) {
            // SAFETY: the slot is idle (see WriteStream::prepare), and its own source is a live buffer of `s.len` bytes.
            let b = unsafe { std::slice::from_raw_parts_mut(s.own, s.len as usize) };
            let Some(generation) = v.next_generation() else {
                sh.io_error("Verification generation space exhausted".into());
                s.len = 0;
                return;
            };
            s.gen = generation;
            stamp_request(b, off, Stamp { worker: tid, gen: generation, run_id: v.run_id.unwrap_or(0), algo: v.algo });
            v.pause_for_test();
        }
    };
    let mut place = Placement::default();
    // A replay runs while its cursor has an op left (the trace's length, read as it goes; no size or time limit).
    let quota_left = |submitted: u64| per_worker_bytes.is_none_or(|lim| submitted < lim) && replay.as_ref().is_none_or(|r| r.lock().map(|mut c| c.peek().is_some()).unwrap_or(false));
    let us = |d: Duration| d.as_nanos() as f64 / 1000.0;
    let mut prev_end: Option<Instant> = None;
    let mut last_measured_end: Option<Instant> = None;
    // The request the lookaside or batch loop has already picked and stamped while it waited for that slot's due time.
    let mut pre: Option<(*mut sys::Slot, u64, bool)> = None;
    if let Some(v) = &size_lines {
        if acc.size_ops.len() < v.len() {
            acc.size_ops.resize(v.len(), 0);
        }
    }
    // This worker's own requests in flight for the busy clock: only its 0 <-> 1 steps take the shared lock.
    let mut busy_n = 0i64;
    match &io {
        Io::Port(port) if tuning.loop_mode == LoopMode::Lookaside => {
            // DiskSpd's loop (IORequestGenerator.cpp v2.2, doWorkUsingIOCompletionPorts): take the oldest ready request
            // and submit it; while requests are still waiting to be submitted, look for completions without waiting
            // (up to qd per look: no more than qd can be in flight); block only when every request is in flight. One clock
            // read per batch of completions (the same latency definition as the batch loop). Each ready slot keeps its
            // completion stamp, so host-held time (completion to resubmit) is still counted per request.
            let mut ents = sys::Entries::new(qd.max(1));
            let mut ready: std::collections::VecDeque<(*mut sys::Slot, Option<Instant>, Option<Instant>)> = slots.iter_mut().map(|s| (&mut **s as *mut sys::Slot, None, None)).collect();
            let mut done: Vec<*mut sys::Slot> = Vec::with_capacity(qd.max(1));
            let mut inflight = 0usize;
            let mut failed = false;
            // Measuring state as of the last completion batch (read once per batch, as in the batch loop).
            let mut measuring = sh.flags.measure.load(Ordering::Acquire);
            let (mut w0, mut w1) = sh.window();
            loop {
                let may_submit = !failed && !sh.flags.stop.load(Ordering::Relaxed) && quota_left(submitted);
                let mut wait_cap_ms = 100u32;
                let mut waiting_for_pace = false;
                if !may_submit {
                    ready.clear();
                } else if let Some(&(_, _, ready_at)) = ready.front() {
                    let due = pacer.peek_due(ready_at);
                    let now = Instant::now();
                    if let Some(d) = due.filter(|&d| now < d) {
                        waiting_for_pace = true;
                        let rem = pace_after_prep(d, || {
                            // Stamps the front request while the pacer holds it, so its CRC32C lands before its due time, not after it. Not for a
                            // replay: its next traced request is taken from the trace only when it is sent (the pacer reads its due time
                            // from the same cursor).
                            if let Some(&(front, _, _)) = ready.front() {
                                if replay.is_none() && pre.is_none_or(|(p, _, _)| p != front) {
                                    // SAFETY: a ready slot is idle (see the submit below); its buffer lives until the worker ends.
                                    let fs = unsafe { &mut *front };
                                    let (o, r, rlen, _) = draw(&mut x, &sh, &mut rng_size);
                                    if size_lines.is_some() {
                                        fs.len = u32::try_from(rlen).unwrap_or(0);
                                    }
                                    prep(fs, r, o);
                                    pre = Some((front, o, r));
                                }
                            }
                        }, Instant::now);
                        if inflight == 0 {
                            std::thread::sleep(rem.min(Duration::from_millis(10)));
                            continue;
                        }
                        wait_cap_ms = pace_wait_ms(rem);
                    } else if !take_credit(&sh.credits) {
                        if inflight == 0 { std::thread::yield_now(); }
                        else { waiting_for_pace = true; wait_cap_ms = 1; }
                    } else if let Some((sp, t_done, _)) = ready.pop_front() {
                        let commit_at = Instant::now();
                        let cohort_start = sh.base + Duration::from_nanos(sh.flags.measure_ns.load(Ordering::Acquire));
                        let (missed, scheduled) = pacer.commit(commit_at, cohort_start);
                        if sh.flags.measure.load(Ordering::Acquire) {
                            acc.arrivals_missed += missed;
                            acc.arrivals_scheduled += scheduled;
                        }
                        let due_cohort = arrival_in_window(&sh, due);
                        // SAFETY: a ready slot is idle (never submitted, or its request has completed); the boxed slot
                        // lives until the worker ends, after this loop.
                        let s = unsafe { &mut *sp };
                        s.intended_start = due;
                        let (off, rd) = match pre.take() {
                            Some((p, o, r)) if p == sp => (o, r),
                            _ => {
                                let (o, r, rlen, _) = draw(&mut x, &sh, &mut rng_size);
                                if size_lines.is_some() {
                                    s.len = u32::try_from(rlen).unwrap_or(0);
                                }
                                prep(s, r, o);
                                (o, r)
                            }
                        };
                        // SAFETY: the slot is idle (see above); its buffer stays alive until the worker ends.
                        let r = if s.len == 0 { Err(0) } else { match t_done {
                            Some(t) if batch_clock => unsafe { sys::submit_at(port, s, off, rd, Some(t)) },
                            _ => unsafe { sys::submit(port, s, off, rd) },
                        } };
                        if due_cohort {
                            acc.arrivals_attempted += 1;
                            if due.is_some_and(|d| commit_at > d) { acc.arrivals_late += 1; }
                        }
                        match r {
                            Ok(()) => {
                                inflight += 1;
                                submitted += s.len as u64;
                                if due_cohort { acc.arrivals_issued += 1; }
                                { let (bw0, bw1) = sh.window(); sh.busy.change_worker(&mut busy_n, sh.ns(s.start), 1, bw0, bw1); }
                                sh.note_submit(s.start, rd, off, s.len as u64);
                                if let Some(t) = t_done {
                                    if measuring && !lean && !batch_clock && !per_entry_stamp {
                                        acc.hold_us += overlap_us(sh.ns(t), sh.ns(s.start), w0, w1);
                                    }
                                }
                            }
                            Err(code) => {
                                give_credit(&sh.credits);
                                if due_cohort { acc.pressure_failures += 1; }
                                if !rd { claims.abandon(off); }
                                if sh.request_failed(if rd { "read" } else { "write" }, off, format!("OS error code {code}")) {
                                    ready.push_back((sp, Some(Instant::now()), None));
                                } else {
                                    failed = true;
                                }
                            }
                        }
                    }
                }
                if inflight == 0 {
                    if ready.is_empty() {
                        break;
                    }
                    continue;
                }
                let ms = if waiting_for_pace { wait_cap_ms } else { lookaside_wait_ms(ready.len(), may_submit && !failed) };
                sys::wait_with(port, &mut ents, &mut done, ms);
                if done.is_empty() && ms == 0 {
                    // The look found nothing: submit the next ready request.
                    continue;
                }
                let t_batch = Instant::now();
                if !done.is_empty() {
                    prev_end = Some(t_batch);
                }
                (w0, w1) = sh.window();
                measuring = counts_in_window(sh.flags.measure.load(Ordering::Acquire), sh.ns(t_batch), w1);
                let bin = if measuring { sh.bin_at(t_batch) } else { 0 };
                if measuring {
                    acc.advance(bin, &sh.bins);
                }
                if !done.is_empty() && !lean {
                    place.seen(sys::current_cpu(group));
                }
                // Flushed writes go last: reads and unflushed completions keep the batch stamp, window check and bin
                // (they completed before any flush of this batch), and the bins advance in order.
                if spec.flush {
                    // SAFETY: every pointer in `done` is a slot of this worker, alive until the worker ends.
                    done.sort_by_key(|&sp| unsafe { !(*sp).is_read });
                }
                let mut counted_late = false;
                for &sp in &done {
                    // SAFETY: the completion port hands back the OVERLAPPED of a slot this worker submitted; `ov` is
                    // the first field of the #[repr(C)] Slot, and the boxed slot lives until the worker ends.
                    let s = unsafe { &mut *sp };
                    inflight -= 1;
                    give_credit(&sh.credits);
                    if let Err(e) = request_outcome(&sh, s) {
                        if arrival_in_window(&sh, s.intended_start) { acc.pressure_failures += 1; }
                        if !s.is_read { claims.abandon(s.off); }
                        if sh.request_failed(if s.is_read { "read" } else { "write" }, sys::slot_offset(s), e) {
                            ready.push_back((sp, Some(Instant::now()), None));
                        } else {
                            failed = true;
                        }
                        continue;
                    }
                    traffic.local.add(s.is_read, s.len as u64);
                    // Every write gets its own flush ("flush after every write"), so a later write in a batch queues behind the
                    // earlier flushes and its latency includes that wait. From its flush on, that write's window check
                    // (the window is read again, so a flush that returns after the stop is not counted), 100 ms bin,
                    // last-done time and think-ready time use the flush-return time, as the blocking loop does.
                    let (mut e_measuring, mut e_bin, mut e_w0, mut e_w1, mut t_slot) = (measuring, bin, w0, w1, t_batch);
                    let flushed_at = if spec.flush && !s.is_read {
                        if let Err(code) = flush_port_checked(&sh, port) {
                            if arrival_in_window(&sh, s.intended_start) { acc.pressure_failures += 1; }
                            sh.io_error(format!("Flushing the file failed ({})", format_flush_error(code)));
                            failed = true;
                            continue;
                        }
                        flush_count += 1;
                        let t = Instant::now();
                        t_slot = t;
                        prev_end = Some(t);
                        (e_w0, e_w1) = sh.window();
                        let (in_win, next_bin) = evaluate_post_flush_window(
                            sh.flags.measure.load(Ordering::Acquire),
                            sh.ns(t),
                            e_w1,
                            sh.bin_at(t),
                        );
                        e_measuring = in_win;
                        e_bin = next_bin;
                        if e_measuring {
                            acc.advance(e_bin, &sh.bins);
                            counted_late = true;
                        }
                        Some(t)
                    } else {
                        None
                    };
                    { let (bw0, bw1) = sh.window(); sh.busy.change_worker(&mut busy_n, sh.ns(t_slot), -1, bw0, bw1); }
                    let (submit_lat, intended_lat) = request_latencies(per_entry_stamp, t_batch, s.start, s.intended_start, flushed_at);
                    let lat = intended_lat.unwrap_or(submit_lat);
                    if arrival_in_window(&sh, s.intended_start) { acc.record_arrival_latency(us(lat)); }
                    if e_measuring {
                        last_measured_end = Some(t_slot);
                        if lean {
                            acc.count(e_bin, s.is_read, s.len as u64, &sh.bins);
                            count_mix_line(&mut acc, size_lines.as_deref(), s.len);
                        } else {
                            let st = sh.ns(s.start);
                            acc.record(e_bin, us(lat), s.intended_start.map(|_| us(submit_lat)), overlap_us(st, st + submit_lat.as_nanos() as u64, e_w0, e_w1), s.is_read, s.len as u64, &sh.bins);
                            count_mix_line(&mut acc, size_lines.as_deref(), s.len);
                            record_split_if_stamped(&mut acc, s.start, s.issued, s.start + submit_lat);
                        }
                    } else {
                        sh.note_ramp(tid as usize, s.len as u64);
                    }
                    if !s.is_read { claims.completed(s.off); }
                    verify_done(verify.as_deref(), checker.as_mut(), &sh, s.buf, s.len, s.off, s.is_read, tid, s.gen);
                    ready.push_back((sp, Some(t_slot), pacer.next_think_ready(t_slot)));
                }
                if measuring || counted_late {
                    let p = &sh.progress[tid as usize];
                    p.ops.store(acc.ops(), Ordering::Relaxed);
                    p.bytes.store(acc.bytes(), Ordering::Relaxed);
                    p.bin.store(acc.cur_bin as u64, Ordering::Release);
                }
            }
        }
        Io::Port(port) => {
            let mut ready: std::collections::VecDeque<(*mut sys::Slot, Option<Instant>, Option<Instant>)> = slots.iter_mut().map(|s| (&mut **s as *mut sys::Slot, None, None)).collect();
            // The completion batch: at most `reap max` completions per wait (default 64), and a wait that needs `reap min`
            // of them returns only when it has that many (clamped to the requests in flight). The buffer is sized by the
            // smaller of reap max and this worker's requests in flight (qd): no more than qd can ever complete at once.
            let (_, reap_cap) = effective_reap(&tuning, qd as u32);
            let batch = (reap_cap as usize).min(qd.max(1));
            let mut reap = sys::Entries::new(batch);
            let mut done: Vec<*mut sys::Slot> = Vec::with_capacity(batch);
            let spin = tuning.poll == PollMode::Spin;
            let mut inflight = 0usize;
            let mut failed = false;
            loop {
                let mut next_wait_ms = if spin { 0u32 } else { 100u32 };
                while !failed && !sh.flags.stop.load(Ordering::Relaxed) && quota_left(submitted) {
                    // Submit batch: while requests are still in flight, hold ready ones until a full batch is ready, so
                    // one submit call carries the whole batch. Never held with nothing in flight (no deadlock), and not
                    // at a stop or the end of the quota.
                    if tuning.submit_batch > 0 && inflight > 0 && ready.len() < tuning.submit_batch as usize {
                        break;
                    }
                    let Some(&(_, _, ready_at)) = ready.front() else { break };
                    let due = pacer.peek_due(ready_at);
                    let now = Instant::now();
                    if let Some(d) = due.filter(|&d| now < d) {
                        let rem = pace_after_prep(d, || {
                            // Stamps the front request while the pacer holds it, so its CRC32C lands before its due time, not after it. Not for a
                            // replay: its next traced request is taken from the trace only when it is sent (the pacer reads its due time
                            // from the same cursor).
                            if let Some(&(front, _, _)) = ready.front() {
                                if replay.is_none() && pre.is_none_or(|(p, _, _)| p != front) {
                                    // SAFETY: a ready slot is idle (see the submit below); its buffer lives until the worker ends.
                                    let fs = unsafe { &mut *front };
                                    let (o, r, rlen, _) = draw(&mut x, &sh, &mut rng_size);
                                    if size_lines.is_some() {
                                        fs.len = u32::try_from(rlen).unwrap_or(0);
                                    }
                                    prep(fs, r, o);
                                    pre = Some((front, o, r));
                                }
                            }
                        }, Instant::now);
                        next_wait_ms = pace_wait_ms(rem);
                        break;
                    }
                    if !take_credit(&sh.credits) {
                        if inflight == 0 { std::thread::yield_now(); }
                        break;
                    }
                    let (sp, t_done, _) = ready.pop_front().unwrap();
                    let commit_at = Instant::now();
                    let cohort_start = sh.base + Duration::from_nanos(sh.flags.measure_ns.load(Ordering::Acquire));
                    let (missed, scheduled) = pacer.commit(commit_at, cohort_start);
                    if sh.flags.measure.load(Ordering::Acquire) {
                        acc.arrivals_missed += missed;
                        acc.arrivals_scheduled += scheduled;
                    }
                    let due_cohort = arrival_in_window(&sh, due);
                    // SAFETY: `sp` is idle and its buffer stays alive until the worker ends, after the drain below.
                    let s = unsafe { &mut *sp };
                    s.intended_start = due;
                    let (off, rd) = match pre.take() {
                        Some((p, o, r)) if p == sp => (o, r),
                        _ => {
                            let (o, r, rlen, _) = draw(&mut x, &sh, &mut rng_size);
                            if size_lines.is_some() {
                                s.len = u32::try_from(rlen).unwrap_or(0);
                            }
                            prep(s, r, o);
                            (o, r)
                        }
                    };
                    let r = if s.len == 0 { Err(0) } else { match t_done {
                        Some(t) if batch_clock => unsafe { sys::submit_at(port, s, off, rd, Some(t)) },
                        _ => unsafe { sys::submit(port, s, off, rd) },
                    } };
                    if due_cohort {
                        acc.arrivals_attempted += 1;
                        if due.is_some_and(|d| commit_at > d) { acc.arrivals_late += 1; }
                    }
                    match r {
                        Ok(()) => {
                            inflight += 1;
                            submitted += s.len as u64;
                            if due_cohort { acc.arrivals_issued += 1; }
                            { let (bw0, bw1) = sh.window(); sh.busy.change_worker(&mut busy_n, sh.ns(s.start), 1, bw0, bw1); }
                            sh.note_submit(s.start, rd, off, s.len as u64);
                            if let Some(t) = t_done {
                                let (w0, w1) = sh.window();
                                if counts_in_window(sh.flags.measure.load(Ordering::Acquire), sh.ns(t), w1) && !per_entry_stamp && !lean && !batch_clock {
                                    acc.hold_us += overlap_us(sh.ns(t), sh.ns(s.start), w0, w1);
                                }
                            }
                        }
                        Err(code) => {
                            give_credit(&sh.credits);
                            if due_cohort { acc.pressure_failures += 1; }
                            if !rd { claims.abandon(off); }
                            if sh.request_failed(if rd { "read" } else { "write" }, off, format!("OS error code {code}")) {
                                ready.push_back((sp, Some(Instant::now()), None));
                            } else {
                                failed = true;
                            }
                            break;
                        }
                    }
                }
                if failed || sh.flags.stop.load(Ordering::Relaxed) || !quota_left(submitted) {
                    ready.clear();
                }
                if inflight == 0 {
                    if ready.is_empty() {
                        break;
                    }
                    if let Some(&(_, _, ready_at)) = ready.front() {
                        if let Some(d) = pacer.peek_due(ready_at) {
                            let now = Instant::now();
                            if now < d {
                                std::thread::sleep(d.saturating_duration_since(now).min(Duration::from_millis(10)));
                            }
                        }
                    }
                    continue;
                }
                reap.set_min(effective_reap(&tuning, inflight as u32).0);
                sys::wait_with(port, &mut reap, &mut done, next_wait_ms);
                // One clock read per batch: the completion time of every entry in it.
                let t_batch = Instant::now();
                if !done.is_empty() {
                    prev_end = Some(t_batch);
                }
                let (w0, w1) = sh.window();
                let tb = sh.ns(t_batch);
                let measuring = counts_in_window(sh.flags.measure.load(Ordering::Acquire), tb, w1);
                let stopping = sh.flags.stop.load(Ordering::Relaxed);
                let bin = if measuring { sh.bin_at(t_batch) } else { 0 };
                if measuring {
                    acc.advance(bin, &sh.bins);
                }
                if !done.is_empty() && !lean {
                    place.seen(sys::current_cpu(group));
                }
                // Flushed writes go last: reads and unflushed completions keep the batch stamp, window check and bin
                // (they completed before any flush of this batch), and the bins advance in order.
                if spec.flush {
                    // SAFETY: every pointer in `done` is a slot of this worker, alive until the worker ends.
                    done.sort_by_key(|&sp| unsafe { !(*sp).is_read });
                }
                let mut counted_late = false;
                for &sp in &done {
                    // SAFETY: the completion port hands back the OVERLAPPED of a slot this worker submitted; `ov` is
                    // the first field of the #[repr(C)] Slot, and the boxed slot lives until the worker ends.
                    let s = unsafe { &mut *sp };
                    inflight -= 1;
                    give_credit(&sh.credits);
                    if let Err(e) = request_outcome(&sh, s) {
                        if arrival_in_window(&sh, s.intended_start) { acc.pressure_failures += 1; }
                        if !s.is_read { claims.abandon(s.off); }
                        if sh.request_failed(if s.is_read { "read" } else { "write" }, sys::slot_offset(s), e) {
                            ready.push_back((sp, Some(Instant::now()), None));
                        } else {
                            failed = true;
                        }
                        continue;
                    }
                    traffic.local.add(s.is_read, s.len as u64);
                    // Every write gets its own flush ("flush after every write"), so a later write in a batch queues behind the
                    // earlier flushes and its latency includes that wait. From its flush on, that write's window check
                    // (the window is read again, so a flush that returns after the stop is not counted), 100 ms bin,
                    // last-done time and think-ready time use the flush-return time, as the blocking loop does.
                    let (mut e_measuring, mut e_bin, mut e_w0, mut e_w1, mut t_slot) = (measuring, bin, w0, w1, t_batch);
                    let flushed_at = if spec.flush && !s.is_read {
                        if let Err(code) = flush_port_checked(&sh, port) {
                            if arrival_in_window(&sh, s.intended_start) { acc.pressure_failures += 1; }
                            sh.io_error(format!("Flushing the file failed ({})", format_flush_error(code)));
                            failed = true;
                            continue;
                        }
                        flush_count += 1;
                        let t = Instant::now();
                        t_slot = t;
                        prev_end = Some(t);
                        (e_w0, e_w1) = sh.window();
                        let (in_win, next_bin) = evaluate_post_flush_window(
                            sh.flags.measure.load(Ordering::Acquire),
                            sh.ns(t),
                            e_w1,
                            sh.bin_at(t),
                        );
                        e_measuring = in_win;
                        e_bin = next_bin;
                        if e_measuring {
                            acc.advance(e_bin, &sh.bins);
                            counted_late = true;
                        }
                        Some(t)
                    } else {
                        None
                    };
                    { let (bw0, bw1) = sh.window(); sh.busy.change_worker(&mut busy_n, sh.ns(t_slot), -1, bw0, bw1); }
                    let (submit_lat, intended_lat) = request_latencies(per_entry_stamp, t_batch, s.start, s.intended_start, flushed_at);
                    let lat = intended_lat.unwrap_or(submit_lat);
                    if arrival_in_window(&sh, s.intended_start) { acc.record_arrival_latency(us(lat)); }
                    if e_measuring {
                        last_measured_end = Some(t_slot);
                        if lean {
                            acc.count(e_bin, s.is_read, s.len as u64, &sh.bins);
                            count_mix_line(&mut acc, size_lines.as_deref(), s.len);
                        } else {
                            let st = sh.ns(s.start);
                            acc.record(e_bin, us(lat), s.intended_start.map(|_| us(submit_lat)), overlap_us(st, st + submit_lat.as_nanos() as u64, e_w0, e_w1), s.is_read, s.len as u64, &sh.bins);
                            count_mix_line(&mut acc, size_lines.as_deref(), s.len);
                            record_split_if_stamped(&mut acc, s.start, s.issued, s.start + submit_lat);
                        }
                    } else {
                        sh.note_ramp(tid as usize, s.len as u64);
                    }
                    if !s.is_read { claims.completed(s.off); }
                    verify_done(verify.as_deref(), checker.as_mut(), &sh, s.buf, s.len, s.off, s.is_read, tid, s.gen);
                    if !stopping && !failed && quota_left(submitted) {
                        ready.push_back((sp, Some(t_slot), pacer.next_think_ready(t_slot)));
                    }
                }
                if measuring || counted_late {
                    let p = &sh.progress[tid as usize];
                    p.ops.store(acc.ops(), Ordering::Relaxed);
                    p.bytes.store(acc.bytes(), Ordering::Relaxed);
                    p.bin.store(acc.cur_bin as u64, Ordering::Release);
                }
            }
        }
        Io::Sync(f) => {
            let mut last_flush = Instant::now();
            let mut dirty_bytes = 0u64;
            let mut slot_ready_at: Option<Instant> = None;
            while !sh.flags.stop.load(Ordering::Relaxed) && quota_left(submitted) {
                // TRIM in the mix: one draw per turn decides whether this turn is a trim of one block of the active range.
                // A trim takes no pacing slot and is not a request; it is timed on its own and kept out of read and write
                // latency. The trim is a synchronous call on this thread, so it runs before the due time.
                if let Some(tp) = trim_mix_pct {
                    if rng_trim.next() % 100 < tp as u64 {
                        let slot = below(rng_trim.next(), slots_n);
                        let toff = raw_base + base_off + slot * step;
                        let t0 = Instant::now();
                        match sys::trim_range(f, toff, bs) {
                            Ok(call) => {
                                if let Err(e) = trim_mix_outcome(call.ranges_processed) {
                                    sh.io_error(format!("A TRIM in the mix was partial: {e}"));
                                    break;
                                }
                                let t1 = Instant::now();
                                // The deallocated part of the range reads as trimmed until a write covers it again.
                                if let Some(m) = &trim_map {
                                    if let Some((o, l)) = super::trim_map::os_trim_span(toff, bs, cfg!(windows)) {
                                        m.mark(o, l);
                                    }
                                }
                                let us = (t1 - t0).as_nanos() as f64 / 1000.0;
                                if counts_in_window(sh.flags.measure.load(Ordering::Acquire), sh.ns(t1), sh.flags.stop_ns.load(Ordering::Acquire)) {
                                    acc.record_trim(us, call.method);
                                }
                            }
                            Err(e) => {
                                sh.io_error(format!("A TRIM in the mix failed: {e}"));
                                break;
                            }
                        }
                        continue;
                    }
                }
                // Fresh data for the next write (refill_pct): before the due time and the submit stamp, so the refill is
                // host-held time and not latency. Done before the tag (`prep`) so the tag is written last.
                if let Some(rp) = refill_pct {
                    let s0 = &mut slots[0];
                    // SAFETY: blocking loop, nothing else touches this slot's buffer; it holds `bs` bytes.
                    let rb = unsafe { std::slice::from_raw_parts_mut(s0.buf, bs as usize) };
                    refill_words(&mut rng_refill, rb, rp);
                }
                let due = pacer.peek_due(slot_ready_at);
                let mut sync_pre: Option<(u64, bool, u64, usize)> = None;
                if let Some(d) = due {
                    if replay.is_none() && Instant::now() < d {
                        // Stamps the request while the pacer holds it (not for a replay; see the queued path), so its CRC32C lands before its due time.
                        let (o, r, rlen, li) = draw(&mut x, &sh, &mut rng_size);
                        slots[0].len = u32::try_from(rlen).unwrap_or(0);
                        prep(&mut slots[0], r, o);
                        sync_pre = Some((o, r, rlen, li));
                    }
                    while Instant::now() < d {
                        if sh.flags.stop.load(Ordering::Relaxed) { break; }
                        std::thread::sleep(d.saturating_duration_since(Instant::now()).min(Duration::from_millis(10)));
                    }
                    if sh.flags.stop.load(Ordering::Relaxed) { break; }
                }
                let commit_at = Instant::now();
                let cohort_start = sh.base + Duration::from_nanos(sh.flags.measure_ns.load(Ordering::Acquire));
                let (missed, scheduled) = pacer.commit(commit_at, cohort_start);
                if sh.flags.measure.load(Ordering::Acquire) {
                    acc.arrivals_missed += missed;
                    acc.arrivals_scheduled += scheduled;
                }
                let (off, rd, rlen, li) = match sync_pre.take() {
                    Some(p) => p,
                    None => {
                        // Block size of this request: the row's size, or the size line drawn for it (size mix). Drawn from the
                        // worker's own size stream, so the offsets and the data do not move with the mix. Set before the tag.
                        let (o, r, rlen, li) = draw(&mut x, &sh, &mut rng_size);
                        slots[0].len = u32::try_from(rlen).unwrap_or(0);
                        prep(&mut slots[0], r, o);
                        (o, r, rlen, li)
                    }
                };
                // Whether this read touches a block trimmed since its last write (rows that trim and read only). Looked up
                // before the timed call, so the lookup is outside latency.
                let reads_trimmed = rd && trim_map.as_ref().is_some_and(|m| m.any(off, rlen));
                let s = &mut slots[0];
                if s.len == 0 { break; }
                // SAFETY: blocking call, nothing else uses the buffer meanwhile; it holds `s.len` bytes.
                let buf = unsafe { std::slice::from_raw_parts_mut(s.buf, s.len as usize) };
                // Throughput includes the host transform. Device service timing starts after it.
                let cipher_ns = if let Some(c) = &mut cipher {
                    let begin = Instant::now();
                    if rd || c.apply(buf, off).is_err() {
                        sh.io_error("Encryption benchmark transform failed".into());
                        break;
                    }
                    begin.elapsed().as_nanos() as u64
                } else { 0 };
                let t0 = Instant::now();
                { let (bw0, bw1) = sh.window(); sh.busy.change_worker(&mut busy_n, sh.ns(t0), 1, bw0, bw1); }
                sh.note_submit(t0, rd, off, bs);
                let due_cohort = arrival_in_window(&sh, due);
                if due_cohort {
                    acc.arrivals_attempted += 1;
                    acc.arrivals_issued += 1;
                    if due.is_some_and(|d| t0 > d) { acc.arrivals_late += 1; }
                }
                // The preadv2 engine passes its RWF flags on every request; every other engine makes the plain pread/pwrite.
                let rwf = super::io_knobs::rwf_flags(&tuning);
                let r = if rd { sys::read_at_rwf(f, buf, off, rwf) } else { sys::write_at_rwf(f, buf, off, rwf) };
                let r = if r.is_ok() && fault_fires(&sh) { Err(std::io::Error::other("injected test fault")) } else { r };
                let mut t1 = Instant::now();
                submitted += rlen;
                let op = if rd { "read" } else { "write" };
                match r {
                    Ok(n) if n as u64 == rlen => {}
                    Ok(n) => {
                        if due_cohort { acc.pressure_failures += 1; }
                        if !rd { claims.abandon(off); }
                        if sh.request_failed(op, off, format!("short transfer: {n} of {rlen} bytes")) { continue; }
                        break;
                    }
                    Err(e) => {
                        if due_cohort { acc.pressure_failures += 1; }
                        if !rd { claims.abandon(off); }
                        if sh.request_failed(op, off, e.to_string()) { continue; }
                        break;
                    }
                }
                traffic.local.add(rd, rlen);
                if !rd {
                    if let Some(m) = &trim_map {
                        m.clear(off, rlen);
                    }
                }
                if !rd && (fsync_n > 0 || spec.flush_bytes.is_some() || spec.flush_ms.is_some()) {
                    sync_writes += 1;
                    dirty_bytes = dirty_bytes.saturating_add(rlen);
                    if (fsync_n > 0 && sync_writes.is_multiple_of(fsync_n as u64))
                        || spec.flush_bytes.is_some_and(|n| dirty_bytes >= n)
                        || spec.flush_ms.is_some_and(|ms| t1.duration_since(last_flush) >= Duration::from_millis(ms)) {
                        flush_count += 1;
                        if let Err(e) = flush_file_checked_faulted(&sh, f) {
                            sh.io_error(format!("Flushing the file failed: {e}"));
                            break;
                        }
                        t1 = Instant::now();
                        last_flush = t1;
                        dirty_bytes = 0;
                    }
                }
                { let (bw0, bw1) = sh.window(); sh.busy.change_worker(&mut busy_n, sh.ns(t1), -1, bw0, bw1); }
                if !lean {
                    place.seen(sys::current_cpu(group));
                }
                if due_cohort {
                    acc.record_arrival_latency(us(due.map(|d| t1.saturating_duration_since(d)).unwrap_or_else(|| t1 - t0)));
                }
                if counts_in_window(sh.flags.measure.load(Ordering::Acquire), sh.ns(t1), sh.flags.stop_ns.load(Ordering::Acquire)) {
                    last_measured_end = Some(t1);
                    acc.cipher_ns = acc.cipher_ns.saturating_add(cipher_ns);
                    let bin = sh.bin_at(t1);
                    if size_lines.is_some() {
                        acc.size_ops[li] += 1;
                    }
                    if reads_trimmed {
                        acc.trim_read_hits += 1;
                    }
                    if lean {
                        acc.count(bin, rd, rlen, &sh.bins);
                    } else {
                        let (w0, w1) = sh.window();
                        let submit_lat = t1 - t0;
                        let lat = due.map(|d| t1.saturating_duration_since(d)).unwrap_or(submit_lat);
                        acc.record(bin, us(lat), (due.is_some() || burst_n.is_some()).then(|| us(submit_lat)), overlap_us(sh.ns(t0), sh.ns(t1), w0, w1), rd, rlen, &sh.bins);
                        if let Some(p) = prev_end {
                            acc.hold_us += overlap_us(sh.ns(p), sh.ns(t0), w0, w1);
                        }
                    }
                    let p = &sh.progress[tid as usize];
                    p.ops.store(acc.ops(), Ordering::Relaxed);
                    p.bytes.store(acc.bytes(), Ordering::Relaxed);
                    p.bin.store(acc.cur_bin as u64, Ordering::Release);
                } else {
                    sh.note_ramp(tid as usize, rlen);
                }
                if !rd { claims.completed(s.off); }
                verify_done(verify.as_deref(), checker.as_mut(), &sh, s.buf, s.len, s.off, s.is_read, tid, s.gen);
                // Burst (burst, burst_delay_us): after every `burst` requests the next one waits `burst_delay_us`, from this
                // completion. The wait is the same kind of wait as think time, so it is outside latency.
                burst_count += 1;
                let burst_wait = match (burst_n, burst_delay) {
                    (Some(n), Some(d)) if burst_count.is_multiple_of(n) => Some(t1 + d),
                    _ => None,
                };
                slot_ready_at = match (pacer.next_think_ready(t1), burst_wait) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                prev_end = Some(t1);
            }
        }
    }
    let cohort_start = sh.base + Duration::from_nanos(sh.flags.measure_ns.load(Ordering::Acquire));
    if let Some(p) = prev_end {
        sh.last_done_ns.fetch_max(sh.ns(p), Ordering::AcqRel);
        sh.first_done_ns.fetch_min(sh.ns(p), Ordering::AcqRel);
    }
    info.last_io_completion_s = split_worker_completion_secs(per_worker_bytes.is_some(), cohort_start, last_measured_end);
    let w_secs = w_start.elapsed().as_secs_f64().max(0.0001);
    // Quota workers finish before the coordinator publishes its stop instant.
    let stop = match sh.flags.stop_ns.load(Ordering::Acquire) {
        u64::MAX => prev_end.unwrap_or_else(Instant::now),
        ns => sh.base + Duration::from_nanos(ns),
    };
    if sh.flags.measure.load(Ordering::Acquire) {
        acc.arrivals_scheduled += pacer.finish_window(cohort_start, stop);
    }
    acc.flush(&sh.bins);
    if let Some(ck) = checker.take() {
        for fault in ck.finish() {
            sh.io_error(fault);
        }
    }
    sh.progress[tid as usize].bin.store(u64::MAX, Ordering::Release);
    let cpu1 = sys::thread_times();
    if tuning.cycles {
        match (cyc0, sys::thread_cycles()) {
            (Some(c0), Some(c1)) => info.cycles = Some(c1.saturating_sub(c0)),
            // The switch is on, so a missing reading is a failed run, not a silent gap in the cycle column.
            _ => sh.io_error("The cycle counter could not be read during the run (the cycles switch is on, so no cycle count was saved for this worker).".into()),
        }
    }
    let cpu_ok = match (cpu0, cpu1) {
        (Some((k0, u0)), Some((k1, u1))) => {
            let (k, u) = (k1.saturating_sub(k0) as f64 / 1e4, u1.saturating_sub(u0) as f64 / 1e4);
            info.kernel_ms = Some(k);
            info.user_ms = Some(u);
            info.cpu_pct = Some((k + u) / 10.0 / w_secs);
            true
        }
        _ => false,
    };
    info.cpus = place.cpus;
    info.migrations = place.migrations;
    info.flushes = flush_count;
    info.last_cpu = place.last;
    if let Io::Port(p) = &io {
        if sys::uring_state(p) == Some(false) {
            sh.ring_fallback.fetch_add(1, Ordering::Relaxed);
        }
    }
    sh.workers_done.fetch_add(1, Ordering::Release);
    // Windows passthrough: this worker's IOCTL issue counts go into the run's sum (the runner reads it after the join).
    #[cfg(windows)]
    if let Io::Port(p) = &io {
        if let Some(st) = p.pt_issue_stats() {
            let mut sum = sh.pt_issue.lock().unwrap_or_else(|e| e.into_inner());
            sum.calls += st.calls;
            sum.pending += st.pending;
            sum.done_in_call += st.done_in_call;
            sum.call_ns = sum.call_ns.saturating_add(st.call_ns);
        }
    }
    drop(io);
    let leaked = leak.load(Ordering::SeqCst);
    drop(slots);
    drop(bufs);
    drop(zbuf);
    WorkerOut { acc, secs: w_secs, traffic: traffic.local, info, cpu_ok, leaked }
}

/// The verify step for one completed request, run after its latency stamp so checking stays out of latency. A read is
/// handed to the worker's checker thread (a fault fails the test, and the message names the offset; the checker's faults are
/// polled here); a write is recorded on the map as the last completed write of its blocks.
#[allow(clippy::too_many_arguments)]
pub(super) fn verify_done(v: Option<&VerifyCtx>, checker: Option<&mut ReadChecker>, sh: &Shared, buf: *mut u8, len: u32, off: u64, is_read: bool, worker: u32, gen: u64) {
    let Some(v) = v else { return };
    if is_read {
        // SAFETY: the request completed, so the kernel is done with `buf`; it holds `len` bytes and nothing else uses it
        // until the slot is resubmitted. The checker copies the bytes before this returns.
        let data = unsafe { std::slice::from_raw_parts(buf, len as usize) };
        if let Some(ck) = checker {
            if let Err(msg) = ck.submit(data, off) {
                sh.io_error(msg);
            }
            if let Some(fault) = ck.take_fault() {
                sh.io_error(fault);
            }
        } else if let Err(msg) = v.check_read(data, off) {
            sh.io_error(msg);
        }
    } else {
        v.record_write(off, len as u64, worker, gen);
    }
}

/// Whether a completion stamped `t_ns` (ns after `base`) belongs to the measured window: measuring has begun and the
/// stamp is not after the stop instant. Completions drained after the stop count only in the traffic totals; including
/// them in the measurement window would inflate MB/s and IOPS.
pub(super) fn counts_in_window(measuring: bool, t_ns: u64, stop_ns: u64) -> bool {
    measuring && t_ns <= stop_ns
}

/// Window decision for a write flush whose completion stamp arrives after the batch completion stamp:
/// excludes flushed writes finishing after `stop_ns` without disturbing earlier completions in the batch.
pub(super) fn evaluate_post_flush_window(
    measure_active: bool,
    flush_done_ns: u64,
    stop_ns: u64,
    flush_bin: usize,
) -> (bool, usize) {
    let in_win = counts_in_window(measure_active, flush_done_ns, stop_ns);
    (in_win, if in_win { flush_bin } else { 0 })
}

/// Whether a paced arrival belongs to the measured offered-load cohort, based on its scheduled due instant rather than
/// submit or completion time. A request may be attempted/completed outside the timed window and still belong to it.
fn arrival_in_window(sh: &Shared, due: Option<Instant>) -> bool {
    let Some(due) = due else { return false };
    let (start, stop) = sh.window();
    sh.flags.measure.load(Ordering::Acquire) && arrival_cohort_contains(sh.ns(due), start, stop)
}

fn arrival_cohort_contains(due_ns: u64, start_ns: u64, stop_ns: u64) -> bool {
    due_ns >= start_ns && due_ns <= stop_ns
}

/// End of the measured window. In split (burst) mode, when every worker finished its quota, it is the last worker's
/// final completion, not the 50 ms poll that noticed it; otherwise it is the poll instant.
pub(super) fn window_end(base: Instant, poll_at: Instant, split_done: bool, measure_ns: u64, last_done_ns: u64) -> Instant {
    if split_done && last_done_ns > measure_ns {
        base + Duration::from_nanos(last_done_ns)
    } else {
        poll_at
    }
}

/// Split-bytes rows expose each worker's final I/O completion relative to the measured-window start.
/// Thread cleanup and join time are deliberately excluded.
pub(super) fn split_worker_completion_secs(
    split_bytes: bool,
    measured_start: Instant,
    last_io: Option<Instant>,
) -> Option<f64> {
    if !split_bytes {
        return None;
    }
    last_io.map(|done| done.saturating_duration_since(measured_start).as_secs_f64())
}

#[cfg(test)]
mod split_worker_completion_tests {
    use super::*;

    #[test]
    fn records_each_worker_last_io_completion_only_for_split_byte_rows() {
        let start = Instant::now();
        assert_eq!(
            split_worker_completion_secs(true, start, Some(start + Duration::from_millis(1250))),
            Some(1.25)
        );
        assert_eq!(
            split_worker_completion_secs(false, start, Some(start + Duration::from_secs(2))),
            None
        );
        assert_eq!(split_worker_completion_secs(true, start, None), None);
        assert_eq!(
            split_worker_completion_secs(true, start, Some(start - Duration::from_secs(1))),
            Some(0.0)
        );
    }
}

/// Formats a `flush_result` error code: Windows HRESULTs (high bit set) as hex (`HRESULT 0x80070005`), otherwise decimal.
fn format_flush_error(code: u32) -> String {
    if (code & 0x8000_0000) != 0 {
        format!("HRESULT 0x{code:08x}")
    } else {
        format!("error {code}")
    }
}

/// Flushes the file behind `port` and reports a failure (Linux io_uring fsync errors are latched by the port).
#[cfg(unix)]
fn flush_port(port: &sys::Port) -> Result<(), u32> {
    sys::flush_result(port)
}
#[cfg(not(unix))]
fn flush_port(port: &sys::Port) -> Result<(), u32> {
    sys::flush_result(port)
}

#[cfg(unix)]
fn flush_file_checked(f: &std::fs::File) -> std::io::Result<()> {
    sys::flush_file_result(f)
}
#[cfg(not(unix))]
fn flush_file_checked(f: &std::fs::File) -> std::io::Result<()> {
    f.sync_all()
}

/// Runs a lightweight QD1 random-read latency probe beside the main workload (`TestSpec::qd1_probe`, 5b).
/// Samples 4 KiB reads at ~1 ms intervals during the measured window and returns latency percentiles.
pub(super) fn run_qd1_probe(sh: Arc<Shared>, io: Io, size: u64, raw_base: u64, seed: u64, rwf: Option<i32>) -> Option<super::result::Qd1ProbeStats> {
    let Io::Sync(f) = io else { return None; };
    while !sh.flags.run.load(Ordering::Acquire) {
        if sh.flags.stop.load(Ordering::Relaxed) {
            return None;
        }
        std::thread::yield_now();
    }
    let probe_bs = 4096u64;
    let slots_n = (size / probe_bs).max(1);
    let mut buf = Aligned::new(probe_bs as usize);
    let slice = buf.slice();
    let mut rng = Xor((seed ^ 0x9E37_79B9_7F4A_7C15).max(1));
    let mut hist = vec![0u64; crate::bench::LAT_BUCKETS];
    let mut ops = 0u64;
    let mut sum_us = 0.0f64;
    let mut max_us = 0.0f64;
    while !sh.flags.stop.load(Ordering::Relaxed) {
        let off = raw_base + below(rng.next(), slots_n) * probe_bs;
        let t0 = Instant::now();
        // The same RWF flags as the row's requests (None = plain pread), so the probe measures the engine it is labelled with.
        let res = sys::read_at_rwf(&f, slice, off, rwf);
        let t1 = Instant::now();
        if let Ok(n) = res {
            if n as u64 == probe_bs {
                let (w0, w1) = sh.window();
                if counts_in_window(sh.flags.measure.load(Ordering::Acquire), sh.ns(t1), w1) && sh.ns(t0) >= w0 {
                    let us = t1.saturating_duration_since(t0).as_secs_f64() * 1e6;
                    let b = super::stats::lat_bucket(us);
                    hist[b] += 1;
                    ops += 1;
                    sum_us += us;
                    if us > max_us { max_us = us; }
                }
            }
        }
        if !sh.flags.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    (ops > 0).then(|| super::result::Qd1ProbeStats {
        ops,
        mean_us: sum_us / ops as f64,
        p50_us: super::stats::pct(&hist, 0.50),
        p99_us: super::stats::pct(&hist, 0.99),
        p999_us: super::stats::pct(&hist, 0.999),
        max_us,
    })
}

/// The leak handle of this worker's port: set when its ring or port was closed without proof that every request completed.
pub(super) fn leak_handle(io: &Io) -> Arc<std::sync::atomic::AtomicBool> {
    match io {
        Io::Port(p) => p.leak_flag(),
        Io::Sync(_) => Arc::new(std::sync::atomic::AtomicBool::new(false)),
    }
}

/// On drop (declared before the port, so it runs after the port has drained or failed to), reports a leaked or crashed
/// worker into the run's traffic totals, the one carrier every exit path (return, stop, error, panic) shares.
pub(super) struct ReportLeak<'a> {
    pub(super) total: &'a std::sync::Mutex<Traffic>,
    pub(super) leak: Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for ReportLeak<'_> {
    fn drop(&mut self) {
        if self.leak.load(std::sync::atomic::Ordering::SeqCst) || std::thread::panicking() {
            self.total.lock().unwrap_or_else(|e| e.into_inner()).leaked = true;
        }
    }
}

/// Memory the kernel may still be using for a request (request slots, I/O buffers). Dropped normally, it is freed;
/// but if this worker's ring was closed without proof that every request completed (the shared flag), the kernel may
/// still read or write it, so it is leaked instead. Declared before the port so the port drains first, also on panic.
pub(super) struct IoMem<T> {
    inner: std::mem::ManuallyDrop<T>,
    leak: Arc<std::sync::atomic::AtomicBool>,
}
impl<T> IoMem<T> {
    pub(super) fn new(inner: T, leak: Arc<std::sync::atomic::AtomicBool>) -> Self {
        Self { inner: std::mem::ManuallyDrop::new(inner), leak }
    }
}
impl<T> std::ops::Deref for IoMem<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.inner
    }
}
impl<T> std::ops::DerefMut for IoMem<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}
impl<T> Drop for IoMem<T> {
    fn drop(&mut self) {
        // W1: a panic can leave requests in flight (OVERLAPPEDs, buffers) that no port drop waits for: leak, never free.
        if !self.leak.load(std::sync::atomic::Ordering::SeqCst) && !std::thread::panicking() {
            // SAFETY: dropped exactly once, here.
            unsafe { std::mem::ManuallyDrop::drop(&mut self.inner) };
        }
    }
}

/// Records the slat/clat split of one completion only when the port stamped its accept time. A request with no stamp
/// (IoRing, the pread fallback, an entry taken inside a wait or by the SQPOLL thread) adds nothing: unknown is never
/// shown as clat 0, and the row's split covers `split_ops` requests.
pub(super) fn record_split_if_stamped(acc: &mut WorkerAcc, start: Instant, issued: Option<Instant>, done: Instant) {
    if issued.is_some() {
        let (sl, cl) = split_latencies(start, issued, done);
        acc.record_split(sl.as_nanos() as f64 / 1000.0, cl.as_nanos() as f64 / 1000.0);
    }
}

/// Splits one request's `start..done` into submit (slat) and device (clat) time at the accept stamp `issued`.
/// `issued` is clamped into `[start, done]`, so slat + clat == done - start exactly. A request the port never
/// accepted (no stamp) is all submit time and no device time.
pub(super) fn split_latencies(start: Instant, issued: Option<Instant>, done: Instant) -> (Duration, Duration) {
    let done = done.max(start);
    match issued {
        Some(t) => {
            let t = t.max(start).min(done);
            (t - start, done - t)
        }
        None => (done - start, Duration::ZERO),
    }
}

// Stamping runs inside the pacing budget. Reading the clock first would
// charge preparation twice and could delay a request that is already due.
fn pace_after_prep(due: Instant, prepare: impl FnOnce(), clock: impl FnOnce() -> Instant) -> Duration {
    prepare();
    due.saturating_duration_since(clock())
}

// Poll completions without blocking when preparation used the entire budget.
fn pace_wait_ms(remaining: Duration) -> u32 {
    if remaining.is_zero() { 0 } else { remaining.as_millis().clamp(1, 50) as u32 }
}

#[cfg(test)]
#[test]
fn paced_wait_counts_preparation_against_the_deadline() {
    let base = Instant::now();
    let due = base + Duration::from_millis(10);
    for (cost, left) in [(0, 10), (2, 8), (10, 0), (12, 0)] {
        let now = std::cell::Cell::new(base);
        let remaining = pace_after_prep(due, || now.set(base + Duration::from_millis(cost)), || now.get());
        assert_eq!(remaining, Duration::from_millis(left));
        assert_eq!(pace_wait_ms(remaining), left as u32);
    }
    assert_eq!(pace_wait_ms(Duration::from_micros(1)), 1);
    assert_eq!(pace_wait_ms(Duration::from_secs(1)), 50);
}

/// Latencies of one async completion: `(submit, intended)`. Both are measured to the same completion time: the batch
/// clock (or now, with per-entry stamps), or, for a flushed write, the instant the flush returned. So the primary
/// (intended) latency is never shorter than the submit latency (docs/TIMING-CONTRACT.md: intended >= submit).
pub(super) fn request_latencies(per_entry_stamp: bool, t_batch: Instant, start: Instant, intended: Option<Instant>, flushed_at: Option<Instant>) -> (Duration, Option<Duration>) {
    let t_done = flushed_at.unwrap_or(if per_entry_stamp { Instant::now() } else { t_batch });
    let submit = t_done.saturating_duration_since(start);
    let intended = intended.map(|t| t_done.saturating_duration_since(t));
    (submit, intended)
}

#[cfg(test)]
mod replay_due_tests {
    use super::*;
    use crate::bench::trace::{scan_replay, ReplayCursor, ReplayPlan, Schedule, TraceStream};

    fn pacer_for(text: &'static str) -> Pacer {
        let mut s = TraceStream::open(text.as_bytes()).unwrap();
        let mut sched = Schedule::new(s.timed, 1.0, None);
        let scan = scan_replay(&mut s, 1 << 20, 4096, &mut sched).unwrap();
        let plan = ReplayPlan { scan, scale: 1.0, idle_cap_ns: None, file_size: 1 << 20, align: 4096 };
        let c = ReplayCursor::new(Box::new(text.as_bytes()), &plan).unwrap();
        let mut p = Pacer::new(Instant::now(), None, None, 4096, 1, None);
        p.replay = Some(Arc::new(std::sync::Mutex::new(c)));
        p
    }

    #[test]
    fn an_untimed_v2_replay_has_no_due_time_so_its_latency_is_not_counted_from_the_run_start() {
        let p = pacer_for("fio version 2 iolog\n/t.bin write 0 4096\n/t.bin read 4096 4096\n");
        assert!(p.peek_due(None).is_none(), "a v2 request has no intended time");
    }

    #[test]
    fn a_timed_v3_replay_is_due_at_its_trace_time() {
        let p = pacer_for("fio version 3 iolog\n0 /t write 0 4096\n5000 /t write 4096 4096\n");
        assert_eq!(p.peek_due(None), Some(p.w_start));
        let p = p;
        p.replay.as_ref().unwrap().lock().unwrap().take();
        assert_eq!(p.peek_due(None), Some(p.w_start + Duration::from_micros(5000)));
    }

    #[test]
    fn paced_due_time_does_not_move_forward_when_the_slot_becomes_ready_late() {
        let start = Instant::now();
        let p = Pacer::new(start, Some(100), None, 4096, 1, None);
        let due = start + Duration::from_millis(10);
        assert_eq!(p.peek_due(Some(start + Duration::from_millis(25))), Some(due));
    }

    #[test]
    fn paced_arrivals_that_expire_while_the_queue_is_full_are_skipped() {
        let start = Instant::now();
        let mut p = Pacer::new(start, Some(100), None, 4096, 1, None);
        let cohort_start = start + Duration::from_millis(15);
        assert_eq!(p.commit(start + Duration::from_millis(35), cohort_start), (2, 2), "20 ms and 30 ms arrivals in the cohort expired");
        assert_eq!(p.peek_due(None), Some(start + Duration::from_millis(40)));
        assert_eq!(p.finish_window(cohort_start, start + Duration::from_millis(50)), 2, "40 ms and exact-stop 50 ms events remain scheduled");
    }

    #[test]
    fn fixed_schedule_counts_only_due_instants_inside_offset_window_and_includes_stop_boundary() {
        let start = Instant::now();
        let mut start_boundary = Pacer::new(start, Some(100), None, 4096, 1, None);
        assert_eq!(start_boundary.finish_window(start + Duration::from_millis(10), start + Duration::from_millis(40)), 4, "due instants exactly at both boundaries are included");
        let mut p = Pacer::new(start, Some(100), None, 4096, 1, None);
        let cohort_start = start + Duration::from_millis(15);
        assert_eq!(p.finish_window(cohort_start, start + Duration::from_millis(40)), 3, "20, 30, and exact-stop 40 ms arrivals");
        let mut duration = Pacer::new(start, Some(100), None, 4096, 1, None);
        assert_eq!(duration.finish_window(cohort_start, start + Duration::from_millis(35)), 2, "a 20 ms measured duration contains only due instants at 20 and 30 ms");
    }

    #[test]
    fn poisson_schedule_counts_due_instants_in_offset_window_exactly() {
        let start = Instant::now();
        let cohort_start = start + Duration::from_millis(7);
        let stop = start + Duration::from_millis(90);
        let mut counted = Pacer::with_arrival(start, Some(1000), None, 4096, 1, None, Arrival::Poisson, 42);
        let actual = counted.finish_window(cohort_start, stop);
        let mut reference = Pacer::with_arrival(start, Some(1000), None, 4096, 1, None, Arrival::Poisson, 42);
        let mut expected = 0;
        while let Some(due) = reference.peek_due(None).filter(|due| *due <= stop) {
            expected += u64::from(due >= cohort_start);
            reference.commit(due, cohort_start);
        }
        assert_eq!(actual, expected, "Poisson due count uses the exact pass boundaries");
    }

    #[test]
    fn low_offered_rate_is_shared_across_workers_without_a_one_iops_floor() {
        let start = Instant::now();
        let p = Pacer::new(start, Some(1), None, 4096, 2, None);
        assert_eq!(p.peek_due(None), Some(start + Duration::from_secs(2)));
    }

    #[test]
    fn outcomes_follow_due_cohort_across_both_pass_boundaries() {
        let start = 100;
        let stop = 200;
        let mut acc = WorkerAcc::new();
        // Completed in-window, but due before start: exclude from this pass's offered-load cohort.
        if arrival_cohort_contains(99, start, stop) { acc.record_arrival_latency(1.0); }
        // Due in-window and drained after stop: include; its due time defines this cohort.
        if arrival_cohort_contains(150, start, stop) { acc.record_arrival_latency(125_000.0); }
        // Due exactly at stop is included by the closed [start, stop] convention.
        if arrival_cohort_contains(200, start, stop) { acc.record_arrival_latency(2.0); }
        assert_eq!(acc.arrivals_completed, 2);
        assert_eq!(acc.arrival_latency_hist.iter().sum::<u64>(), 2);
        assert!(acc.arrival_latency_max_us >= 125_000.0, "post-stop completion latency remains in its due cohort");
    }
}

#[cfg(test)]
mod io_mem_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct Counted(Arc<AtomicUsize>);
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Stands in for the port: its drop is what drains the ring and, when it cannot, raises the leak flag.
    struct PortLike(Arc<AtomicBool>, bool);
    impl Drop for PortLike {
        fn drop(&mut self) {
            if self.1 {
                self.0.store(true, Ordering::SeqCst);
            }
        }
    }

    #[test]
    fn io_memory_is_freed_unless_its_own_port_raised_the_flag() {
        let freed = Arc::new(AtomicUsize::new(0));
        let ok = Arc::new(AtomicBool::new(false));
        drop(IoMem::new(Counted(freed.clone()), ok));
        assert_eq!(freed.load(Ordering::SeqCst), 1, "healthy port: memory freed");
        let bad = Arc::new(AtomicBool::new(true));
        drop(IoMem::new(Counted(freed.clone()), bad));
        assert_eq!(freed.load(Ordering::SeqCst), 1, "port flagged: memory leaked, not freed");
    }

    /// A worker that panicked (or leaked) is reported to the run totals on every exit path: `ReportLeak` marks the run's
    /// `Traffic.leaked` from its Drop, and the flag survives the merge of worker totals.
    #[test]
    fn a_crashed_worker_reaches_the_run_totals_on_every_exit() {
        let total = std::sync::Mutex::new(Traffic::default());
        let flag = Arc::new(AtomicBool::new(false));
        // Panic: reported even though the worker never returned a WorkerOut.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _report = ReportLeak { total: &total, leak: flag.clone() };
            panic!("worker crashed");
        }));
        assert!(r.is_err());
        assert!(total.lock().unwrap().leaked);
        // Clean exit: nothing reported. Flagged port: reported.
        let total2 = std::sync::Mutex::new(Traffic::default());
        drop(ReportLeak { total: &total2, leak: Arc::new(AtomicBool::new(false)) });
        assert!(!total2.lock().unwrap().leaked);
        drop(ReportLeak { total: &total2, leak: Arc::new(AtomicBool::new(true)) });
        assert!(total2.lock().unwrap().leaked);
        // The flag survives the merge of a worker's totals.
        let mut t = Traffic::default();
        t.merge(Traffic { leaked: true, ..Default::default() });
        assert!(t.leaked);
    }

    /// N1/W1: a panic unwinds the port before the memory (the worker's declaration order). The memory is then leaked
    /// whether or not the port managed to drain: a port that cannot drain (a Linux ring closed without a CQE for every
    /// request, or a Windows port whose bounded wait ran out) must never see its buffers or OVERLAPPEDs freed while
    /// requests are still in flight.
    #[test]
    fn a_panic_with_requests_in_flight_never_frees_the_memory() {
        for port_failed in [false, true] {
            let freed = Arc::new(AtomicUsize::new(0));
            let flag = Arc::new(AtomicBool::new(false));
            let (f2, flag2) = (freed.clone(), flag.clone());
            let r = std::panic::catch_unwind(move || {
                let _mem = IoMem::new(Counted(f2), flag2.clone());
                let _port = PortLike(flag2, port_failed);
                let mut inflight = 3; // injected pending ops
                while inflight > 0 {
                    if inflight == 2 {
                        panic!("worker loop panicked with requests in flight");
                    }
                    inflight -= 1;
                }
            });
            assert!(r.is_err());
            assert_eq!(freed.load(Ordering::SeqCst), 0, "port_failed={port_failed}: memory must be leaked, not freed");
        }
        // The same structure without a panic frees normally.
        let freed = Arc::new(AtomicUsize::new(0));
        {
            let flag = Arc::new(AtomicBool::new(false));
            let _mem = IoMem::new(Counted(freed.clone()), flag.clone());
            let _port = PortLike(flag, false);
        }
        assert_eq!(freed.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod latency_tests {
    use super::*;

    #[test]
    fn paced_flushed_write_has_intended_at_least_submit_and_both_include_the_flush() {
        let base = Instant::now();
        let start = base;
        let intended = Some(base); // paced: the slot was due the moment it was submitted
        let t_batch = base + Duration::from_millis(10);
        let flushed_at = Some(base + Duration::from_millis(50)); // fsync took 40 ms
        let (submit, intended_lat) = request_latencies(false, t_batch, start, intended, flushed_at);
        let intended_lat = intended_lat.unwrap();
        assert_eq!(submit, Duration::from_millis(50), "submit latency includes the flush");
        assert_eq!(intended_lat, Duration::from_millis(50), "intended latency includes the flush too");
        assert!(intended_lat >= submit, "TIMING-CONTRACT: intended >= submit");
    }

    #[test]
    fn unflushed_batch_completion_uses_the_batch_clock_for_both() {
        let base = Instant::now();
        let t_batch = base + Duration::from_millis(7);
        let (submit, intended) = request_latencies(false, t_batch, base + Duration::from_millis(1), Some(base), None);
        assert_eq!(submit, Duration::from_millis(6));
        assert_eq!(intended.unwrap(), Duration::from_millis(7));
        let (submit, intended) = request_latencies(false, t_batch, base, None, None);
        assert_eq!(submit, Duration::from_millis(7));
        assert!(intended.is_none());
    }
}

#[cfg(test)]
mod request_buffer_tests {
    use super::*;

    /// A write after a read on the same slot. The read lands in the read buffer and returns zeros (what an unmapped block
    /// gives); the write must still send the prepared bytes, with the requested zeroed share after its tag.
    #[test]
    fn a_write_after_a_read_on_the_same_slot_keeps_the_compress_share() {
        let len = 16 * 4096;
        let mut own = Aligned::new(len);
        let mut rbuf = Aligned::new(len);
        own.slice().fill(0x5A);
        apply_compress_pct(own.slice(), 60);
        tag_block(own.slice(), 3, 1, 0);
        let mut slot = sys::Slot::new(own.slice().as_mut_ptr(), len as u32);
        slot.rbuf = rbuf.slice().as_mut_ptr();
        let r = request_buffer(&slot, true, false, None);
        assert!(std::ptr::eq(r, slot.rbuf), "a read lands in the read buffer, not the write source");
        unsafe { std::slice::from_raw_parts_mut(r, len) }.fill(0);
        let w = request_buffer(&slot, false, false, None);
        assert!(std::ptr::eq(w, slot.own), "a write uses the write source");
        let w = unsafe { std::slice::from_raw_parts_mut(w, len) };
        tag_block(w, 3, 2, 0);
        let want = ((4096 * 60 + 50) / 100) as usize;
        for unit in w.chunks(4096) {
            assert_eq!(unit[16..].iter().filter(|&&b| b == 0).count(), want, "the zeroed share after the write tag");
        }
    }

    /// A dedupe row sends the shared source on P% of its writes (drawn per write, as `prep` does), never on a read, and a
    /// plain row never. The shared source is never the slot's own buffer, so the units it sends are the same bytes every time.
    #[test]
    fn a_dedupe_row_sends_the_shared_source_on_its_share_of_writes_only() {
        let mut rng = Xor(0x1234_5678_9ABC_DEF1);
        for pct in [0u64, 10, 50, 90] {
            let n = 200_000u64;
            let hits = (0..n).filter(|_| write_uses_shared(false, false, &mut rng, pct)).count() as f64;
            let share = 100.0 * hits / n as f64;
            assert!((share - pct as f64).abs() < 0.5, "dedupe {pct}%: measured {share:.2}% of writes on the shared source");
        }
        assert!((0..1000).all(|_| !write_uses_shared(true, false, &mut rng, 100)), "a read never uses the write source");
        assert!((0..1000).all(|_| write_uses_shared(false, true, &mut rng, 0)), "cdm_z always uses the shared source");
        let mut own = Aligned::new(4096);
        let mut z = Aligned::new(4096);
        let slot = sys::Slot::new(own.slice().as_mut_ptr(), 4096);
        let zptr = z.slice().as_mut_ptr();
        assert!(std::ptr::eq(request_buffer(&slot, false, true, Some(zptr)), zptr), "a dedupe write sends the shared source");
        assert!(std::ptr::eq(request_buffer(&slot, false, false, Some(zptr)), slot.own), "an other write sends its own source");
    }

    /// Drives the production per-request step (`WriteStream::prepare`, which the worker's `prep` calls) for `writes`
    /// writes on one slot, and hashes every 4 KiB unit of the buffer each request sends. Returns (units sent, units
    /// identical to one sent earlier, the buffer each request sent was the shared source, the own source held a tag).
    fn written_stream(pattern: &str, dedupe_pct: u64, writes: u64) -> (u64, u64, u64, u64) {
        use std::hash::{Hash, Hasher};
        let len = 2 * 4096;
        let mut own = Aligned::new(len);
        let mut z = Aligned::new(len);
        let mut x = Xor(0xDED0_0000_0000_0001);
        for b in [own.slice(), z.slice()] {
            for c in b.chunks_mut(8) {
                let v = x.next().to_le_bytes();
                c.copy_from_slice(&v[..c.len()]);
            }
        }
        let zptr = z.slice().as_mut_ptr();
        let mut slot = sys::Slot::new(own.slice().as_mut_ptr(), len as u32);
        let stream = WriteStream { cdm_z: pattern == "cdm_z", unique: tags_writes(pattern), dedupe_pct, worker: 3, warm: false };
        let mut rng = Xor(0x5EED_0000_0000_0002 ^ dedupe_pct);
        let mut write_seq = 0u64;
        let mut seen = std::collections::HashSet::new();
        let (mut units, mut repeats, mut shared_sends, mut tagged_own) = (0u64, 0u64, 0u64, 0u64);
        for w in 0..writes {
            if stream.prepare(&mut slot, false, (w % 64) * len as u64, Some(zptr), &mut rng, &mut write_seq) {
                tagged_own += 1;
            }
            if std::ptr::eq(slot.buf, zptr) {
                shared_sends += 1;
            }
            // SAFETY: `slot.buf` is `own` or `z`, both live for this function and `len` bytes long.
            let sent = unsafe { std::slice::from_raw_parts(slot.buf, len) };
            for unit in sent.chunks(4096) {
                units += 1;
                let mut h = std::collections::hash_map::DefaultHasher::new();
                unit.hash(&mut h);
                if !seen.insert(h.finish()) {
                    repeats += 1;
                }
            }
        }
        (units, repeats, shared_sends, tagged_own)
    }

    #[test]
    fn a_write_that_sends_the_shared_buffer_leaves_its_own_source_alone() {
        let len = 2 * 4096;
        let (mut own, mut shared) = (Aligned::new(len), Aligned::new(len));
        let zptr = shared.slice().as_mut_ptr();
        let mut rng = Xor(7);
        for (dedupe_pct, touched) in [(100, false), (0, true)] {
            own.slice().fill(0);
            let mut slot = sys::Slot::new(own.slice().as_mut_ptr(), len as u32);
            let stream = WriteStream { cdm_z: false, unique: true, dedupe_pct, worker: 1, warm: true };
            stream.prepare(&mut slot, false, 0, Some(zptr), &mut rng, &mut 0);
            assert_eq!(std::ptr::eq(slot.buf, zptr), dedupe_pct == 100);
            // The second line of each unit holds no tag, so only the warming changes it.
            assert_eq!(own.slice()[64..72].iter().any(|&b| b != 0), touched, "dedupe {dedupe_pct}%");
        }
    }

    #[test]
    fn a_warmed_write_touches_every_line_of_its_source_and_only_rows_with_depth_warm() {
        // The default: every size on Linux; on Windows only writes of 1 MiB and up.
        const KIB: u64 = 1024;
        for smallest in [512, 4 * KIB, 64 * KIB, 1024 * KIB, 4096 * KIB] {
            assert!(warms_by_default(true, smallest), "Linux, {smallest} bytes");
        }
        for (smallest, on) in [(512, false), (4 * KIB, false), (128 * KIB, false), (1024 * KIB - 512, false), (1024 * KIB, true), (4096 * KIB, true)] {
            assert_eq!(warms_by_default(false, smallest), on, "Windows, {smallest} bytes");
        }
        assert_eq!(warms_source(true, 32, None, 4 * KIB, None), cfg!(target_os = "linux"));
        assert!(warms_source(true, 8, None, 1024 * KIB, None));
        assert!(!warms_source(true, 1, None, 1024 * KIB, None), "QD1 stays off at every size");
        // A size mix follows its smallest line, so a mix with small writes keeps the default for small writes.
        let mut spec: TestSpec = serde_json::from_value(serde_json::json!({"name": "mix", "bs": 1048576, "qd": 8, "threads": 1, "seq": false, "read_pct": 0})).unwrap();
        assert_eq!(smallest_request(&spec), 1024 * KIB);
        spec.size_mix = serde_json::from_value(serde_json::json!([{"bs": 4096, "pct": 50}, {"bs": 1048576, "pct": 50}])).unwrap();
        assert_eq!(smallest_request(&spec), 4 * KIB);
        // Turned on: tagged patterns with more than one request in flight and no compress share.
        assert!(warms_source(true, 32, None, 4 * KIB, Some(true)) && warms_source(true, 2, Some(0), 4 * KIB, Some(true)));
        assert!(!warms_source(true, 1, None, 4 * KIB, Some(true)), "QD1: the touch would sit on the request's own path");
        assert!(!warms_source(false, 32, None, 4 * KIB, Some(true)), "zero, repeat and cdm_z keep their exact bytes");
        assert!(!warms_source(true, 32, Some(50), 4 * KIB, Some(true)), "a compress share keeps its exact bytes");
        // Turned off: never, on either OS and at any size.
        assert!(!warms_source(true, 32, None, 4 * KIB, Some(false)) && !warms_source(true, 8, None, 1024 * KIB, Some(false)));
        // Through the production step: every 64-byte line of the sent source differs from the previous send, and no
        // 4 KiB unit repeats.
        let len = 2 * 4096;
        let mut own = Aligned::new(len);
        let mut x = Xor(0x0A11_0000_0000_0003);
        for c in own.slice().chunks_mut(8) {
            c.copy_from_slice(&x.next().to_le_bytes());
        }
        let mut slot = sys::Slot::new(own.slice().as_mut_ptr(), len as u32);
        let stream = WriteStream { cdm_z: false, unique: true, dedupe_pct: 0, worker: 1, warm: true };
        let (mut rng, mut seq) = (Xor(7), 0u64);
        let mut prev = own.slice().to_vec();
        let mut seen = std::collections::HashSet::new();
        for w in 0..500u64 {
            assert!(stream.prepare(&mut slot, false, w * len as u64, None, &mut rng, &mut seq));
            // SAFETY: `slot.buf` is `own`, live for this test and `len` bytes long.
            let sent = unsafe { std::slice::from_raw_parts(slot.buf, len) }.to_vec();
            for (i, (a, b)) in sent.chunks(64).zip(prev.chunks(64)).enumerate() {
                assert_ne!(a, b, "write {w}: line {i} was not touched");
            }
            for unit in sent.chunks(4096) {
                assert!(seen.insert(unit.to_vec()), "write {w}: a 4 KiB unit repeated");
            }
            prev = sent;
        }
    }

    #[test]
    fn identical_4k_units_in_the_written_stream_track_the_dedupe_share() {
        assert_eq!(written_stream("random", 0, 4000).1, 0, "no dedupe: every unit sent is different");
        for pct in [25u64, 50, 90] {
            let (units, repeats, _, _) = written_stream("random", pct, 4000);
            let share = 100.0 * repeats as f64 / units as f64;
            assert!((share - pct as f64).abs() < 2.0, "dedupe {pct}%: {share:.2}% of the 4 KiB units sent repeat an earlier unit");
        }
    }

    #[test]
    fn the_tag_gate_and_the_shared_source_follow_the_pattern_through_prepare() {
        // "random" and "unique" tag every own-source write; the own source is sent on the writes the dedupe share does not take.
        let (_, _, _, tagged) = written_stream("random", 0, 500);
        assert_eq!(tagged, 500, "every random write tags its own source");
        assert_eq!(written_stream("unique", 0, 500).3, 500, "unique tags too");
        // "repeat" and "zero" stay untagged, so their own-source writes are identical units: a deliberate repeat.
        let (units, repeats, _, tagged) = written_stream("repeat", 0, 500);
        assert_eq!(tagged, 0, "repeat never tags");
        assert!(repeats >= units - 2, "untagged own writes repeat the same bytes");
        // "cdm_z" sends the shared source on every write and never repeats a different unit.
        let (_, _, shared, _) = written_stream("cdm_z", 0, 500);
        assert_eq!(shared, 500, "cdm_z sends the shared source on every write");
    }
}

#[cfg(test)]
mod fill_range_tests {
    use super::*;
    use crate::bench::verify;

    /// The raw verify fill writes [base, base + size) and stamps each unit with its own absolute offset: nothing below base
    /// (the raw edge reserve) is written, and the last unit of the range carries its header.
    #[test]
    fn fill_range_writes_only_base_to_base_plus_size_with_absolute_stamps() {
        let Some(dir) = crate::bench::scratch_dir("fill-range") else { return };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("fill.bin");
        let base = 1u64 << 20;
        let size = (4u64 << 20) + 8192; // more than one chunk, ending in a partial chunk
        let f = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path).unwrap();
        f.set_len(base + size + 4096).unwrap();
        let o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: false, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Default::default(), buffers: Default::default() };
        let stop = AtomicBool::new(false);
        let traffic = std::sync::Mutex::new(Traffic::default());
        fill_range(&f, base, size, &o, 7, &stop, &traffic, &|_| {}, Some((99, verify::VerifyAlgo::Crc32c))).unwrap();
        drop(f);
        let data = std::fs::read(&path).unwrap();
        assert!(data[..base as usize].iter().all(|&b| b == 0), "nothing below base is written");
        assert!(data[(base + size) as usize..].iter().all(|&b| b == 0), "nothing past base + size is written");
        assert_eq!(&data[base as usize..base as usize + 4], b"MAPV");
        let last = (base + size - verify::UNIT as u64) as usize;
        assert_eq!(&data[last..last + 4], b"MAPV");
        assert_eq!(u64::from_le_bytes(data[last + 8..last + 16].try_into().unwrap()), last as u64, "stamped with its absolute offset");
        assert_eq!(traffic.lock().unwrap().prepared, size);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
#[test]
fn submissions_cannot_cross_an_edge_or_wrap() {
    for off in [0, 4095, 4096, 8192, 8193, u64::MAX] {
        assert_eq!(request_fits(off, 4096, 4096, 8192), matches!(off, 4096 | 8192));
    }
    assert!(!request_fits(0, 0, 0, 4096));
    let now = Instant::now();
    let mut pace = Pacer::new(now, Some(10), None, 4096, 1, None);
    assert_eq!(pace.finish_window(now, now + Duration::from_secs(1)), 10);
    assert_eq!(pace.finish_window(now, now + Duration::from_secs(1)), 0);
}

fn request_fits(off: u64, len: u64, base: u64, span: u64) -> bool {
    len != 0 && off >= base && off.checked_add(len).is_some_and(|end| end - base <= span)
}

// One worker owns these reservations, including a prepared but unsent paced request.
// A successful completion hands the claim to record_write, which publishes before releasing.
struct PendingWrites<'a> {
    ctx: Option<&'a VerifyCtx>,
    pending: std::cell::RefCell<std::collections::HashMap<u64, u64>>,
}
impl PendingWrites<'_> {
    fn acquire(&self, off: u64, len: u64) -> bool {
        let Some(ctx) = self.ctx else { return true };
        if !ctx.claim_write(off, len) { return false; }
        self.pending.borrow_mut().insert(off, len);
        true
    }
    fn completed(&self, off: u64) {
        if self.ctx.is_some() { self.pending.borrow_mut().remove(&off); }
    }
    fn abandon(&self, off: u64) {
        if let Some(ctx) = self.ctx {
            if let Some(len) = self.pending.borrow_mut().remove(&off) { ctx.abandon_write(off, len); }
        }
    }
}
impl Drop for PendingWrites<'_> {
    fn drop(&mut self) {
        if let Some(ctx) = self.ctx {
            for (off, len) in self.pending.get_mut().drain() { ctx.abandon_write(off, len); }
        }
    }
}

#[cfg(test)]
#[test]
fn abandoned_and_cancelled_requests_release_their_claims() {
    let ctx = VerifyCtx::new(verify::VerifyMode::OnRead, Some(17), Some(Arc::new(verify::VerifyMap::new(4))));
    {
        let claims = PendingWrites { ctx: Some(&ctx), pending: Default::default() };
        assert!(claims.acquire(0, 8192));
        assert!(!ctx.claim_write(4096, 4096));
        claims.abandon(0);
        assert!(claims.acquire(4096, 4096));
        assert!(!claims.acquire(u64::MAX - 1, 4096));
    }
    assert!(ctx.claim_write(0, 8192));
    ctx.abandon_write(0, 8192);
}

#[cfg(test)]
#[test]
fn mixed_batch_keeps_pre_stop_read_and_excludes_post_stop_flushed_write() {
    let bins = Bins::new();
    let mut acc = WorkerAcc::new();
    let stop_ns = 1_000_000_000u64;

    let read_done_ns = 999_900_000u64;
    assert!(counts_in_window(true, read_done_ns, stop_ns));
    acc.record(9, 120.0, None, 120.0, true, 4096, &bins);

    let (post_flush_in_win, post_flush_bin) = evaluate_post_flush_window(true, 1_005_000_000, stop_ns, 10);
    assert!(!post_flush_in_win);
    assert_eq!(post_flush_bin, 0);

    assert_eq!(evaluate_post_flush_window(true, stop_ns, stop_ns, 9), (true, 9));

    acc.flush(&bins);
    assert_eq!(acc.ops(), 1);
    assert_eq!(acc.bytes(), 4096);
    assert_eq!(bins.bytes_vec().iter().sum::<u64>(), 4096);
}

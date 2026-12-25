use super::*;
use super::verify::{self, VerifyCtx, VerifyMap};

/// Name of a run folder MapIO creates: `mapio-bench-<pid>-<ms>` (digits only), and its pid; None for anything else.
pub(super) fn bench_dir_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(sys::DIR_PREFIX)?;
    let (pid, ms) = rest.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(ms) {
        return None;
    }
    pid.parse().ok()
}

/// What the startup sweep did with one folder in a drive root.
#[derive(Debug, Clone, PartialEq)]
pub enum Swept {
    Removed(PathBuf),
    /// Left alone, with the reason.
    Kept(PathBuf, &'static str),
}

const OWNERSHIP: &str = ".mapio-owner";
pub(super) fn mark_files(dir: &Path, kind: &str, count: u32) -> std::io::Result<()> {
    let id = sys::DirGuard::open(dir)?.key()?;
    crate::history_io::save_atomic(&dir.join(OWNERSHIP), &format!("1|{kind}|{count}|{id}"))
}

fn owned_files(dir: &Path, guard: &sys::DirGuard) -> Option<(String, u32)> {
    let p = dir.join(OWNERSHIP);
    let md = std::fs::symlink_metadata(&p).ok()?;
    if !md.is_file() || !is_plain_entry(&md) || md.len() > 1024 { return None; }
    let text = std::fs::read_to_string(p).ok()?;
    let mut fields = text.split('|');
    if fields.next()? != "1" { return None; }
    let kind = fields.next()?;
    let count = fields.next()?.parse().ok()?;
    if !matches!(kind, "copy" | "multi") || fields.next()? != guard.key().ok()? || fields.next().is_some() { return None; }
    Some((kind.to_string(), count))
}

fn owned_name(name: &str, owner: &Option<(String, u32)>) -> bool {
    let Some((kind, count)) = owner else { return false };
    if name == OWNERSHIP { return true; }
    let copy = kind == "copy";
    if copy && name == "prefill.bin" { return true; }
    let num = if copy { name.strip_prefix("f_").and_then(|s| s.strip_suffix(".bin")) }
        else { name.strip_prefix("mapio-bench-mf").and_then(|s| s.strip_suffix(".tmp")) };
    num.and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| n < *count &&
        name == if copy { format!("f_{n:06}.bin") } else { multi_file_name(n) })
}

/// Refuse links and Windows reparse points during cleanup.
pub(super) fn is_plain_entry(md: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        md.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    {
        !md.file_type().is_symlink()
    }
}

/// Removes stale `mapio-bench-*` folders whose owning process is gone. Folders that are links or hold anything else are
/// left alone. The folder is held open (no delete sharing, reparse refused) while its file is deleted.
pub fn sweep_root(root: &Path, running: &dyn Fn(u32) -> bool) -> Vec<Swept> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(pid) = bench_dir_pid(&name) else { continue };
        let dir = e.path();
        // symlink_metadata: the entry itself, never what a link points to.
        let Ok(md) = std::fs::symlink_metadata(&dir) else { continue };
        if !is_plain_entry(&md) || !md.is_dir() {
            out.push(Swept::Kept(dir, "a link or not a folder"));
            continue;
        }
        if running(pid) {
            out.push(Swept::Kept(dir, "its process is running"));
            continue;
        }
        // Hold the folder open (no delete sharing; refused if it is a reparse point) while looking inside and deleting.
        let Ok(guard) = sys::DirGuard::open(&dir) else {
            out.push(Swept::Kept(dir, "could not be held open"));
            continue;
        };
        let entries: Vec<std::fs::DirEntry> = match std::fs::read_dir(&dir) {
            Ok(r) => match r.collect::<Result<Vec<_>, _>>() {
                Ok(v) => v,
                Err(_) => { out.push(Swept::Kept(dir, "incomplete directory listing")); continue; }
            },
            Err(_) => {
                out.push(Swept::Kept(dir, "could not be listed"));
                continue;
            }
        };
        let owner = owned_files(&dir, &guard);
        let only_ours = entries.iter().all(|f| {
            (owned_name(&f.file_name().to_string_lossy(), &owner) || f.file_name() == "mapio-bench.tmp" || super::filler::is_ballast_name(&f.file_name().to_string_lossy())) && std::fs::symlink_metadata(f.path()).map(|m| m.is_file() && is_plain_entry(&m)).unwrap_or(false)
        });
        if !only_ours {
            out.push(Swept::Kept(dir, "holds something other than the test file and fullness ballast"));
            continue;
        }
        if entries.iter().filter(|f| f.file_name() != OWNERSHIP).any(|f| std::fs::remove_file(f.path()).is_err())
            || (owner.is_some() && std::fs::remove_file(dir.join(OWNERSHIP)).is_err()) {
            out.push(Swept::Kept(dir, "the test file could not be deleted"));
            continue;
        }
        drop(guard);
        // remove_dir removes only an empty folder (and only a link itself if it were swapped for one now).
        match std::fs::remove_dir(&dir) {
            Ok(()) => out.push(Swept::Removed(dir)),
            Err(_) => out.push(Swept::Kept(dir, "the folder could not be removed")),
        }
    }
    out
}

/// The startup sweep over every fixed and RAM-disk drive root. Removable drives are left out on purpose (a stick or
/// card may belong to another PC, or be pulled mid-sweep); network drives are never touched.
pub fn sweep_stale() -> Vec<Swept> {
    let mut roots = sys::sweep_roots();
    // Folders a drive profile registered (it writes into a chosen folder, which the drive-root list never visits).
    for r in super::profile_guard::registered_sweep_roots(&super::profile_guard::data_dir()) {
        if !roots.contains(&r) {
            roots.push(r);
        }
    }
    roots.iter().flat_map(|r| sweep_root(r, &sys::pid_running)).collect()
}

/// The CPU an `affinity_list` entry names. Linux: the kernel's CPU number, mapped the way the topology reader maps it
/// (group = id / 256), so a machine with more than 255 CPUs pins to the CPU asked for. Windows: processor group 0 only,
/// and a number a `Cpu` cannot hold (over 255) is refused with its value; it is never cast down to another CPU.
pub(super) fn cpu_from_list_entry(n: u32) -> Result<Cpu, String> {
    #[cfg(unix)]
    {
        if n > 65_535 * 256 + 255 {
            return Err(format!("CPU {n} in the affinity list is out of range."));
        }
        Ok(cpu_from_linux_id(n))
    }
    #[cfg(not(unix))]
    {
        // A worker pins with a one-word mask in processor group 0: CPUs 0-63. Anything else would fail in the worker, after the
        // test file was made, so it is refused here.
        u8::try_from(n).ok().filter(|&c| c < 64).map(|number| Cpu { group: 0, number }).ok_or_else(|| format!("CPU {n} in the affinity list cannot be pinned on Windows: MapIO pins within processor group 0, CPUs 0-63."))
    }
}

/// Why a run that is not an existing-file run has no writer check.
pub(super) fn writer_check_note(physical: bool) -> &'static str {
    if physical { "a raw disk: there is no file to check" } else { "not an existing-file run: MapIO made the file itself" }
}

/// Every `affinity_list` entry must be a CPU this machine has (the topology lists the machine's CPUs). It narrows the late
/// failures; it does not remove them: the process affinity mask and job-object limits are not applied on Windows.
pub(super) fn check_affinity_list_present(list: &[u32], t: &Topology) -> Result<(), String> {
    for &n in list {
        let cpu = cpu_from_list_entry(n)?;
        if !t.cores.iter().flatten().any(|c| *c == cpu) {
            return Err(format!("CPU {n} in the affinity list is not available: this machine has no such CPU."));
        }
    }
    Ok(())
}

/// Block sizes the engine accepts: whole 512-byte sectors, no larger than the test file. No size ceiling; a buffer the
/// machine cannot allocate is reported when it is made.
pub(super) fn check_block_size(name: &str, bs: u64, size: u64) -> Result<(), String> {
    if bs == 0 || !bs.is_multiple_of(512) {
        return Err(format!("{name}: block size {bs} bytes is not a whole number of 512-byte sectors."));
    }
    u32::try_from(bs).map_err(|_| format!("{name}: {bs} bytes will not fit the I/O request length field."))?;
    if bs > size {
        return Err(format!("{name}: block size {} is larger than the {} test file.", human(bs), human(size)));
    }
    Ok(())
}

fn check_request_span(t: &TestSpec, size: u64, sector: u64) -> Result<(), String> {
    let start = t.offset_mb.unwrap_or(0).checked_mul(1 << 20).ok_or("offset overflows byte address")?;
    let available = size.checked_sub(start).ok_or("offset exceeds target")?;
    let limit = match t.range_mb {
        Some(mb) => mb.checked_mul(1 << 20).ok_or("range overflows byte address")?.min(available),
        None => available,
    };
    let check = |name: &str, bs: u64| -> Result<(), String> {
        check_block_size(name, bs, limit)?;
        if sector == 0 || !bs.is_multiple_of(sector) || !t.align.unwrap_or(bs).max(512).is_multiple_of(sector) {
            return Err(format!("{name}: request is not aligned to a {sector}-byte sector."));
        }
        Ok(())
    };
    check(&t.name, t.bs)?;
    if t.dist.as_deref() == Some("paired-copy") && limit / t.bs.max(1) < 2 {
        return Err("Linked copy needs room for both the source and destination".into());
    }
    for st in t.streams.iter().flatten() { check(&st.name, st.bs)?; }
    for line in t.size_mix.iter().flatten() {
        check(&t.name, line.bs)?;
        if line.bs > t.bs { return Err(format!("{}: size exceeds the slot buffer", t.name)); }
    }
    Ok(())
}

/// Linux raw access remains subject to the identity and in-use gates.
#[cfg(unix)]
pub(super) const LINUX_RAW_READS_ENABLED: bool = true;

/// Added to the run's error when a worker had to leak its I/O buffers (its ring could not be proven drained).
pub(super) const RESTART_NOTE: &str = " A worker's I/O buffers were kept instead of freed because the kernel could not confirm its requests finished; restart MapIO to get that memory back.";

/// Refuse disabled Linux raw access before the device is opened or probed.
#[cfg(unix)]
fn linux_raw_switch_check(enabled: bool) -> Result<(), String> {
    if enabled {
        Ok(())
    } else {
        Err("Refused: Linux raw device access is disabled until the raw gate is verified on Linux.".into())
    }
}

/// The serial a raw run binds to: the typed one when a caller gave one, otherwise the drive's own live serial read at run
/// start. The gates below still refuse an empty serial. Pure.
pub(super) fn chosen_or_live_serial(typed: &str, live: &str) -> String {
    if typed.trim().is_empty() { live.trim().to_string() } else { typed.to_string() }
}

/// A raw run that writes has to come with the drive's serial: the disk number alone can be another drive by the time it starts.
fn raw_write_needs_serial(disk: u32, given: &str, writes: bool) -> Result<(), String> {
    if writes && given.trim().is_empty() {
        return Err(format!("Refused: this run writes to {disk_name} and was given without the drive's serial. The disk number alone can change; choose the drive again, or put its serial in the run file.", disk_name = super::disk_label(disk)));
    }
    Ok(())
}

/// Why the raw gate refused. `NeedsSerial` is the one refusal a caller may waive (the ERASE confirmation was missing at run start).
#[derive(Debug, PartialEq, Eq)]
pub(super) enum RawGateError {
    NeedsSerial(String),
    Refused(String),
}

impl RawGateError {
    pub(super) fn into_message(self) -> String {
        match self {
            RawGateError::NeedsSerial(m) | RawGateError::Refused(m) => m,
        }
    }
}

/// Safety gate for raw physical-disk targets.
pub(super) fn check_raw_gate(info: &sys::PhysicalGateInfo, writable: bool, expected_serial: &str, confirm_token: Option<&str>) -> Result<(), String> {
    check_raw_gate_typed(info, writable, expected_serial, confirm_token).map_err(RawGateError::into_message)
}

/// Same gate with a typed refusal, so callers never have to match on message text.
pub(super) fn check_raw_gate_typed(info: &sys::PhysicalGateInfo, writable: bool, expected_serial: &str, confirm_token: Option<&str>) -> Result<(), RawGateError> {
    #[cfg(unix)]
    let reads_enabled = LINUX_RAW_READS_ENABLED;
    #[cfg(not(unix))]
    let reads_enabled = true;
    check_raw_gate_typed_with(info, writable, expected_serial, confirm_token, reads_enabled)
}

/// The gate with the Linux read switch passed in, so the checks behind the switch are testable while it is off.
/// Test-only: production code can only use the shipped switch (`check_raw_gate`).
#[cfg(test)]
#[cfg(target_os = "linux")]
pub(super) fn check_raw_gate_with(info: &sys::PhysicalGateInfo, writable: bool, expected_serial: &str, confirm_token: Option<&str>, linux_reads_enabled: bool) -> Result<(), String> {
    check_raw_gate_typed_with(info, writable, expected_serial, confirm_token, linux_reads_enabled).map_err(RawGateError::into_message)
}

fn check_raw_gate_typed_with(info: &sys::PhysicalGateInfo, writable: bool, expected_serial: &str, confirm_token: Option<&str>, linux_reads_enabled: bool) -> Result<(), RawGateError> {
    use RawGateError::{NeedsSerial, Refused};
    #[cfg(unix)]
    if !linux_reads_enabled {
        return Err(Refused("Refused: Linux raw device access is disabled until the raw gate is verified on Linux.".into()));
    }
    #[cfg(not(unix))]
    let _ = linux_reads_enabled;
    if info.is_boot_system_paging {
        return Err(Refused(format!("Refused: {} ({}) is a boot, system, or paging disk.", super::disk_label(info.disk_number), info.model)));
    }
    // Linux refuses any disk in use for reads and writes alike: mounted, holder-backed (dm, md, LVM), partitioned or
    // swap. The audit folds these into `has_formatted_volume`; the open plan names the exact condition. A disk whose
    // state could not be read never reaches here (`physical_info` returns an error, which also refuses).
    #[cfg(unix)]
    if info.has_formatted_volume {
        let what = if writable { "raw writes" } else { "raw reads" };
        return Err(Refused(format!("Refused: disk {} ({}) is mounted, has holders, partitions or swap; Linux {what} need an idle disk.", info.disk_number, info.model)));
    }
    if info.serial.trim().is_empty() || !info.serial.trim().eq_ignore_ascii_case(expected_serial.trim()) {
        return Err(Refused(format!("Refused: {} serial mismatch (expected '{}', got '{}').", super::disk_label(info.disk_number), expected_serial, info.serial)));
    }
    if writable {
        if info.has_formatted_volume {
            return Err(Refused(format!("Refused: {} ({}) has a formatted volume; raw writes require an unpartitioned or RAW disk.", super::disk_label(info.disk_number), info.model)));
        }
        // The ERASE confirmation (exact text). The drive's identity is the serial check above, not this word.
        if !crate::probe::purge::erase_confirmed(confirm_token.unwrap_or("")) {
            return Err(NeedsSerial(format!("Refused: raw writes on {} ({}) need the ERASE confirmation: type ERASE exactly. The drive's serial is '{}'.", super::disk_label(info.disk_number), info.model, info.serial.trim())));
        }
    }
    Ok(())
}

/// Flags that come from the kind of target: a cached open on a file, and an honest note on every raw-disk run. The volume
/// check is a fact about the whole run (`volumes_checked`, set once at its start): when it was made, every raw row says
/// `exclusive_is_lock_state` (no volumes were found and nothing is held, so "exclusive" is a lock state, not proof), read
/// rows included; a read-only raw run on Windows did not make it, because reading a mounted disk is legitimate there
/// (`raw_read_volumes_unchecked`).
pub(super) fn push_target_flags(flags: &mut Vec<String>, exclusive: bool, physical: bool, volumes_checked: bool) {
    if !exclusive {
        flags.push(FLAG_CACHED_OPEN_SUSPECTED.into());
    }
    if physical && volumes_checked {
        flags.push(FLAG_EXCLUSIVE_IS_LOCK_STATE.into());
    }
    #[cfg(windows)]
    if physical && !volumes_checked {
        flags.push(FLAG_RAW_READ_VOLUMES_UNCHECKED.into());
    }
    #[cfg(not(windows))]
    let _ = volumes_checked;
}

/// The re-check in `run_test`: identity was verified at run start, so only a missing ERASE confirmation is waived.
pub(super) fn recheck_raw_gate(info: &sys::PhysicalGateInfo, writable: bool, expected_serial: &str) -> Result<(), String> {
    match check_raw_gate_typed(info, writable, expected_serial, None) {
        Err(RawGateError::NeedsSerial(_)) if writable => Ok(()),
        other => other.map_err(RawGateError::into_message),
    }
}

pub(super) const RAW_EDGE_RESERVE: u64 = 1 << 20;

/// DRIVE_LAYOUT_INFORMATION_EX starts with PartitionStyle and PartitionCount (DWORDs).
#[cfg(test)]
pub(super) fn raw_layout_has_partitions(layout: &[u8]) -> Result<bool, String> {
    let count = layout.get(4..8).ok_or("Refused: truncated disk partition layout.")?;
    Ok(u32::from_le_bytes(count.try_into().unwrap()) != 0)
}

/// Parses `STORAGE_ACCESS_ALIGNMENT_DESCRIPTOR` (7 DWORDs): returns `(logical, physical)` sector sizes.
#[cfg(any(windows, test))]
pub(super) fn parse_alignment_descriptor(alignment: &[u32], returned_bytes: u32) -> Result<(u32, u32), String> {
    if returned_bytes < 28 || alignment.len() < 7 || alignment[4] == 0 || alignment[5] == 0 || alignment[6] != 0 {
        return Err("unsupported or unaligned sector geometry.".into());
    }
    Ok((alignment[4], alignment[5]))
}

pub(super) fn raw_usable_size(disk_size: u64, requested: u64, sector: u32, edge: u64) -> Result<u64, String> {
    let sector = u64::from(sector);
    if sector == 0 || sector > ALIGN as u64 || !(ALIGN as u64).is_multiple_of(sector) || !edge.is_multiple_of(sector) {
        return Err("Refused: disk sector alignment is incompatible with the raw edge reserve.".into());
    }
    let available = disk_size.checked_sub(2 * edge).filter(|&a| a > 0).ok_or("Refused: disk is too small for raw edge reserves.")?;
    let usable = requested.min(available) / sector * sector;
    if usable == 0 { return Err("Refused: no aligned raw test range remains.".into()); }
    Ok(usable)
}

#[allow(clippy::too_many_arguments)]
/// The pinning of one test: the CPU each worker is pinned to (None = not pinned). The affinity list names the CPUs itself;
/// otherwise the mode's plan on the machine's layout, limited to the run's NUMA node. Shared by the pre-flight check
/// (`check_pinning`, before any file is prepared) and the test itself, so the two cannot disagree.
/// The pinning mode a row of `threads` workers runs with and records, `auto` resolved for that row (`auto_affinity`:
/// Auto = kept in one L3 domain by `auto_plan`, None = left to the OS; with a NUMA node auto leaves placement to the OS,
/// as none did), and the note its result records.
pub(super) fn row_affinity(o: &Opts, threads: usize) -> (Affinity, Option<&'static str>) {
    if o.affinity == Affinity::Auto {
        if o.buffers.node.is_some() {
            return (Affinity::None, Some("auto: not pinned (a NUMA node is set)"));
        }
        let (mode, note) = auto_affinity(threads, o.topology.as_deref(), o.affinity_start);
        return (mode, Some(note));
    }
    (o.affinity, o.topology.as_deref().and_then(|t| class_note(o.affinity, t)))
}

pub(super) fn pins_for(spec: &TestSpec, o: &Opts) -> Result<Vec<Option<Cpu>>, String> {
    let threads = spec.threads.max(1) as usize;
    let (mode, _) = row_affinity(o, threads);
    if mode == Affinity::Auto && o.affinity_list.is_empty() {
        let t = o.topology.as_deref().ok_or_else(|| format!("{}: auto placement without a processor layout", spec.name))?;
        return auto_plan(threads, t, o.affinity_start).ok_or_else(|| format!("{}: auto placement found no L3 cache domain", spec.name));
    }
    if !o.affinity_list.is_empty() && o.buffers.node.is_some() {
        return Err(format!("{}: numa and affinity_list cannot be combined: the list names the CPUs itself, so no node limit would apply. Drop numa or the list.", spec.name));
    }
    if !o.affinity_list.is_empty() {
        return (0..threads).map(|tid| cpu_from_list_entry(o.affinity_list[tid % o.affinity_list.len()]).map(Some).map_err(|e| format!("{}: {e}", spec.name))).collect();
    }
    match &o.topology {
        // A NUMA node limits the pinning order to that node's processors.
        Some(t) => {
            // Workers pinned into a node with fewer processors than workers would share processors silently (the plan wraps),
            // which is not what a node run measures: refused, with the counts, before any file is written.
            if let (Some(n), true) = (o.buffers.node, mode != Affinity::None) {
                let cpus = t.restricted_to_node(n).cores.iter().flatten().count();
                if threads > cpus {
                    return Err(format!("{}: numa node:{n} has {cpus} logical processors and the test has {threads} pinned workers, so workers would share processors. Use fewer workers, or no pinning.", spec.name));
                }
            }
            run_affinity_plan(mode, threads, t, o.affinity_start, o.buffers.node).map_err(|e| format!("{}: {e}", spec.name))
        }
        None if mode != Affinity::None => Err("The processor layout was not read, so workers cannot be pinned.".into()),
        None => Ok(vec![None; threads]),
    }
}

/// Checks the pinning of every test before any file is prepared or opened: the numa and affinity_list conflict, a missing
/// layout, and each test's plan on the run's node.
pub(super) fn check_pinning(tests: &[TestSpec], o: &Opts) -> Result<(), String> {
    for spec in tests {
        pins_for(spec, o)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
pub(super) fn run_test(path: &Path, size: u64, def_secs: u64, spec: &TestSpec, o: &Opts, run_seed: u64, stop: &Arc<AtomicBool>, traffic_total: &Arc<std::sync::Mutex<Traffic>>, verify: Option<Arc<VerifyCtx>>, tick: impl FnMut(f64, f64, f64)) -> Result<TestResult, String> {
    run_test_with_map(path, size, def_secs, spec, o, run_seed, stop, traffic_total, verify, None, tick)
}

/// One pass of a row, with the row's trimmed-block map when the run keeps one across the row's passes (`trim_map`). A row
/// that trims and reads but is given no map gets a fresh one for this pass.
#[allow(clippy::too_many_arguments)]
/// The reads and drive logs of a wait on the test file.
fn file_probe(path: &Path, size: u64, o: &Opts) -> super::idle_wait::Probe {
    let file = o.ident.and_then(|id| sys::open_sync(path, false, true, false, id).ok());
    super::idle_wait::Probe::new(file, 0, size, super::telemetry::log_source_for(path).ok())
}

pub(super) fn run_test_with_map(path: &Path, size: u64, def_secs: u64, spec: &TestSpec, o: &Opts, run_seed: u64, stop: &Arc<AtomicBool>, traffic_total: &Arc<std::sync::Mutex<Traffic>>, verify: Option<Arc<VerifyCtx>>, trim_map: Option<Arc<super::trim_map::TrimMap>>, mut tick: impl FnMut(f64, f64, f64)) -> Result<TestResult, String> {
    validate_controls(spec, o)?;
    let record_to = check_record(spec, o.physical.is_some(), o.existing, Some(path), o.trace_dir.as_deref())?;
    let trim_map = match trim_map {
        Some(m) => Some(m),
        None if super::trim_map::needs_map(spec) => Some(Arc::new(super::trim_map::TrimMap::new(size, super::trim_map::map_unit(spec)).map_err(|e| format!("Refused: {}: {e}.", spec.name))?)),
        None => None,
    };
    if o.existing {
        // Second check, at the point of use: validation at run start is not the only thing standing between a write
        // spec and a file MapIO did not create. The length is read again too (the file may have been truncated since).
        if let Some(why) = existing::first_write_reason(std::slice::from_ref(spec), false, false) {
            return Err(existing::read_only_refusal(path, &why));
        }
        match std::fs::metadata(path) {
            Ok(m) if m.len() >= size => {}
            Ok(m) => return Err(format!("Refused: \"{}\" is now {} bytes, shorter than the {} test; it changed since the run started.", path.display(), m.len(), human(size))),
            Err(e) => return Err(format!("Refused: \"{}\" can no longer be read: {e}", path.display())),
        }
    }
    // A replay is checked before anything else touches the file (its refusals stop the row before any TRIM or I/O).
    // Before any TRIM or I/O: a zero round would never advance, so no segment could ever be released.
    if spec.steady == Some(0) {
        return Err(format!("Refused: {}: a steady-state round must be at least 1 s.", spec.name));
    }
    let each = spec.file_count.filter(|n| *n > 1).map_or(size, |n| multi_file_bytes(size, n, spec.bs.max(1)));
    check_request_span(spec, each, 512)?;
    check_pattern(&o.pattern)?;
    let (replay, replay_path) = match spec.replay_trace {
        Some(_) => {
            let (plan, p) = load_replay(spec, o.physical.is_some(), o.existing, size, o.trace_dir.as_deref())?;
            (Some(plan), Some(p))
        }
        None => (None, None),
    };
    // Multi-file row (`file_count` above 1, created test files only; `row_refusal` checked the rest): the files are made
    // and filled here, and each worker opens its own. On NTFS, 16 workers on one file stop near 620K IOPS for 4 KiB
    // random writes where 16 files reach 1.45M (DiskSpd 2.3 on G:, 2026-12-14): the shared file, not the drive, is the limit.
    let multi = match spec.file_count.filter(|n| *n > 1) {
        Some(n) if o.physical.is_none() && !o.existing => Some(MultiFiles::prepare(path, size, n, spec, o, run_seed, stop, traffic_total)?),
        _ => None,
    };
    // TRIM percent (5f): `trim_space_pct` or legacy `trim_pct` deallocates the leading share before this pass.
    let mut trim = match spec.effective_trim_space_pct().filter(|p| *p > 0) {
        Some(pct) => Some(super::trim_prealloc::trim_share(path, size, pct, o, verify.is_some()).map_err(|e| format!("{}: {e}", spec.name))?),
        None => None,
    };
    // The drive releases the blocks in its own time: the pass starts on a quiet drive, `trim_and_settle_s` sets the quiet stretch.
    if let Some(t) = trim.as_mut().filter(|t| t.bytes_requested > 0) {
        let asked = u32::try_from(spec.trim_and_settle_s.unwrap_or(0)).unwrap_or(u32::MAX);
        let wait = super::idle_wait::wait("TRIM", super::idle_wait::Rules::new(asked, 0), file_probe(path, size, o), stop);
        if wait.outcome == super::idle_wait::Outcome::Stopped {
            return Err("stopped".into());
        }
        t.idle_wait = Some(wait);
    }
    // The TRIM percent share is deallocated too: reads of it count as reads of trimmed blocks.
    if let (Some(m), Some(t)) = (&trim_map, &trim) {
        m.mark(0, t.bytes_requested);
    }
    // No run-length limit. `secs: 0` records until Stop.
    let secs = spec.secs.unwrap_or(def_secs.max(1));
    let until_stop = secs == 0;
    let ramp = if spec.split_bytes { 0 } else { spec.ramp.unwrap_or(0) };
    let needs_more = spec.min_ops.is_some() || spec.min_bytes.is_some() || spec.steady.is_some();
    // A replay row ends when its trace is exhausted (`secs` does not cut it short) and has no time limit of its own; a
    // cap the user set (`cap`) stops it there, flagged `replay_truncated`. The timeline has no length limit (`timeline`).
    let cap = match replay.as_ref() {
        Some(_) => replay_cap(spec.cap),
        // A row that runs until a count or steady state, or records until Stop, has no cap unless it names one (a cap of 0 is
        // no cap, on every branch). No default time limit; a named cap is never below the row's run time.
        None if until_stop => spec.cap.filter(|c| *c > 0),
        None if needs_more => spec.cap.filter(|c| *c > 0).map(|c| c.max(secs)),
        None => Some(secs),
    };
    let past_cap = |el: Duration| cap.is_some_and(|c| el >= Duration::from_secs(c));
    // Burst protocol: the settings the planner put on the row, and (write rows) the live cache-cliff watch over the ramp's and
    // the window's 100 ms bins. A mixed row is watched on its total rate, the same series in the ramp and in the window.
    let bset = spec.burst_settings.clone().unwrap_or_default();
    let watch_on = spec.burst_plan.is_some() && spec.read_pct < 100;
    let mut watch: Option<super::burst_protocol::CliffWatch> = watch_on.then(|| super::burst_protocol::CliffWatch::new(&bset));
    let mut cliff: Option<super::burst_protocol::Cliff> = None;
    let mut cliff_in_window = false;
    // Bytes the run had written before this row (the preparation fill and every earlier row), for the cliff's run total.
    // `written` already holds the prep fill (`prepared` is the part of it the fill wrote), so it is the run's whole write.
    let (run_written_before, last_write_ms) = traffic_total.lock().map(|t| (t.written, t.last_write_ms)).unwrap_or((0, 0));
    // The run state before a watched write row: bytes written so far and the idle since the last write (None before any write).
    let row_state = watch_on.then(|| {
        let idle = if last_write_ms > 0 { now_ms().saturating_sub(last_write_ms) as f64 / 1000.0 } else { f64::NAN };
        super::run_state::row_state_before(run_written_before, idle)
    });
    // How the measured window ended: on a cap below a floor the row named (`floor_not_reached`), on its byte cap.
    let mut floor_missed = false;
    let mut byte_capped = false;
    let worker_specs: Vec<(usize, TestSpec)> = if let Some(streams) = &spec.streams {
        let total_t = streams.iter().try_fold(0u32, |n, st| n.checked_add(st.threads.max(1))).ok_or("stream thread count overflow")?;
        let mut out = Vec::new();
        out.try_reserve_exact(total_t as usize).map_err(|_| "cannot allocate stream workers")?;
        for (s_idx, st) in streams.iter().enumerate() {
            let count = st.threads.max(1);
            let mut w_spec = spec.clone();
            w_spec.name = st.name.clone();
            w_spec.bs = st.bs;
            w_spec.qd = st.qd.max(1);
            w_spec.threads = total_t;
            w_spec.seq = st.seq;
            w_spec.read_pct = st.read_pct;
            if let Some(rate) = st.rate_mbps {
                // Pacer divides a row cap by the total worker count.
                w_spec.rate_mbps = Some(rate * f64::from(total_t) / f64::from(count));
            }
            w_spec.streams = None;
            for _ in 0..count {
                out.push((s_idx, w_spec.clone()));
            }
        }
        out
    } else {
        let n = spec.threads.max(1);
        (0..n).map(|_| (0usize, spec.clone())).collect()
    };
    let threads = worker_specs.len() as u32;
    let qd = spec.qd.max(1) as usize;
    let mut pins_spec = spec.clone();
    pins_spec.threads = threads;
    for (_, ws) in &worker_specs {
        buffer_check(&ws.name, ws.bs, ws.qd, 1)?;
    }
    let pins = pins_for(&pins_spec, o)?;
    // An existing file is shared for reading only while the workers hold it: no other program can open it for writing.
    let _share = if o.existing { Some(sys::ReadOnlyShare::enter()) } else { None };
    let sync = use_sync(o.sync_q1, qd);
    let (row_mode, row_note) = row_affinity(o, threads as usize);
    let oversub = o.topology.as_ref().is_some_and(|t| l3_oversubscribed(row_mode, threads as usize, t, o.affinity_start));
    // The replay is read from its file while the row runs (the checking pass above kept nothing per op), and the recording
    // is written as the row runs: both are opened last, after every refusal, so a refused row leaves no recording behind.
    let cursor: Option<super::worker::ReplayHandle> = match (replay.as_ref(), replay_path.as_deref()) {
        (Some(rp), Some(p)) => {
            let f = super::trace::open_trace_file(p).map_err(|e| format!("Refused: {}: {e}.", spec.name))?;
            let c = super::trace::ReplayCursor::new(Box::new(std::io::BufReader::with_capacity(64 << 10, f)), rp).map_err(|e| format!("Refused: {}: {e}", spec.name))?;
            Some(Arc::new(std::sync::Mutex::new(c)))
        }
        _ => None,
    };
    let record_sink = match record_to.as_deref() {
        Some(dest) => Some(super::trace::RecordSink::new(create_recording(dest).map_err(|e| format!("{}: could not create the recording {} (a recording is created new, never overwritten): {e}", spec.name, dest.display()))?, &path.to_string_lossy())),
        None => None,
    };
    let sh = Arc::new(Shared {
        credits: spec.shared_qd.map(|n| AtomicU64::new(u64::from(n))),
        flags: Flags { stop: AtomicBool::new(false), run: AtomicBool::new(false), measure: AtomicBool::new(ramp == 0), measure_ns: AtomicU64::new(0), stop_ns: AtomicU64::new(u64::MAX) },
        next_seq: SeqCursor(AtomicU64::new(spec.seq_start.unwrap_or(0))),
        workers_done: AtomicU64::new(0),
        ring_fallback: AtomicU64::new(0),
        pt_issue: Default::default(),
        last_done_ns: AtomicU64::new(0),
        first_done_ns: AtomicU64::new(u64::MAX),
        base: Instant::now(),
        bins: Bins::new(),
        progress: (0..threads).map(|_| Progress::default()).collect(),
        errors: AtomicU64::new(0),
        first_error: std::sync::Mutex::new(None),
        error_budget: spec.error_budget.unwrap_or(0),
        fatal: std::sync::Mutex::new(None),
        recent_failures: std::sync::Mutex::new(std::collections::VecDeque::new()),
        error_log: o.error_log.as_ref().map(|l| (l.clone(), spec.name.clone(), l.begin_pass())),
        #[cfg(test)]
        fault_every: super::worker::FAULT_PLAN.with(|c| c.get()),
        #[cfg(test)]
        fault_seen: AtomicU64::new(0),
        #[cfg(test)]
        flush_fault_every: super::worker::FLUSH_FAULT_PLAN.with(|c| c.get()),
        #[cfg(test)]
        flush_seen: AtomicU64::new(0),
        #[cfg(test)]
        panic_every: super::worker::PANIC_PLAN.with(|c| c.get()),
        #[cfg(test)]
        panic_seen: AtomicU64::new(0),
        setup: std::sync::Mutex::new(None),
        busy: super::trace::BusyClock::new(),
        record: record_sink.map(std::sync::Mutex::new),
    });
    // If this coordinator panics, the workers it started keep running detached: this tells them to stop (they can still be
    // mid-request for a moment, which is why a panic also leaves a raw target's disk offline, see `OfflineGuard`).
    struct StopOnDrop(Arc<Shared>);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.flags.stop.store(true, Ordering::Relaxed);
        }
    }
    let _stop_workers = StopOnDrop(sh.clone());
    let bs = spec.bs;
    let mut handles: Vec<std::thread::JoinHandle<WorkerOut>> = Vec::with_capacity(worker_specs.len());
    let mut stream_indices: Vec<usize> = Vec::with_capacity(worker_specs.len());
    let mut fallback_n = 0usize; // workers whose io_uring ring could not be created (Linux)
    let per_worker_bytes: Option<u64> = if spec.split_bytes { spec.min_bytes.map(|total| total.div_ceil(threads as u64).max(bs)) } else { None };
    // The passthrough engine's target facts, read again for this row (the run read them once before any lock).
    let mut pt: Option<super::nvme_passthrough::PtTarget> = None;
    let (exclusive, ident_opt) = if let Some((disk_no, ref exp_ser)) = o.physical {
        let info = sys::physical_info(disk_no)?;
        let writable = spec.is_write_row();
        check_request_span(spec, size, u64::from(info.sector_size))?;
        // Identity was already verified at run start; for writes, confirm_token was checked at run start.
        recheck_raw_gate(&info, writable, exp_ser)?;
        if o.tuning.engine == Engine::Passthrough {
            pt = Some(sys::passthrough_target(disk_no, exp_ser, &info, spec.bs).map_err(|e| format!("{}: {e}", spec.name))?);
        }
        // "Exclusive" here is not proof of anything: for writes it only means no volumes were found on the disk at the
        // start (the Windows check step holds nothing); for reads on Windows nothing was checked. The result says so
        // with FLAG_EXCLUSIVE_IS_LOCK_STATE / FLAG_RAW_READ_VOLUMES_UNCHECKED.
        (true, None)
    } else {
        if o.tuning.engine == Engine::Passthrough {
            return Err(format!("Refused: {}: the passthrough engine needs a raw NVMe target.", spec.name));
        }
        let Some(ident) = o.ident else { return Err("The test file was not prepared.".into()) };
        // A file MapIO did not create and only reads is probed with read access only (never write access to a file that may
        // not be ours); a test that writes needs write access anyway.
        let probed = if o.existing && spec.read_pct == 100 { sys::probe_exclusive_read_only(path, ident) } else { sys::probe_exclusive(path, ident) };
        let mut ex = probed.map_err(|e| format!("Could not check the test file: {e}"))?;
        if let Some(m) = &multi {
            for (p, id) in &m.files {
                ex &= sys::probe_exclusive(p, *id).map_err(|e| format!("Could not check the test file {}: {e}", p.display()))?;
            }
        }
        (ex, Some(ident))
    };
    for (tid_usize, (stream_idx, w_spec)) in worker_specs.into_iter().enumerate() {
        let tid = tid_usize as u32;
        let w_bs = w_spec.bs;
        let w_qd = w_spec.qd.max(1) as usize;
        let w_sync = use_sync(o.sync_q1, w_qd);
        let writable = w_spec.read_pct < 100;
        // A multi-file row's worker opens its own file (worker i on file i mod count).
        let (path, ident_opt, size) = match &multi {
            Some(m) => {
                let (p, id) = m.of(tid);
                (p.as_path(), Some(*id), m.each)
            }
            None => (path, ident_opt, size),
        };
        let opened = if let Some((disk_no, ref exp_ser)) = o.physical {
            if let Some(t) = pt {
                // Passthrough: the raw gate runs inside the open (serial, live identity, write gate when the row writes).
                sys::open_physical_passthrough(disk_no, writable, exp_ser, &t).map(Io::Port)
            } else if w_sync {
                sys::open_physical_sync(disk_no, writable, o.unbuffered, o.write_through, open_random_hint(o.tuning.open), exp_ser).map(Io::Sync)
            } else {
                sys::open_physical_async(disk_no, writable, o.unbuffered, o.write_through, open_random_hint(o.tuning.open), exp_ser).map(Io::Port)
            }
        } else {
            let ident = ident_opt.unwrap();
            if o.tuning.engine == Engine::Ioring && !w_sync {
                // The IoRing engine (Windows, test files only; `io_knobs` refuses it everywhere else).
                sys::open_ioring_as(path, open_access(o.tuning.open, w_spec.read_pct), open_random_hint(o.tuning.open), o.unbuffered, o.write_through, ident, w_spec.qd.max(1)).map(Io::Port)
            } else if o.tuning.engine == Engine::Libaio && !w_sync {
                // Linux native AIO (test files, O_DIRECT; `io_knobs` refuses the other shapes before this).
                sys::open_libaio_as(path, open_access(o.tuning.open, w_spec.read_pct), open_random_hint(o.tuning.open), o.unbuffered, o.write_through, ident).map(Io::Port)
            } else if o.tuning.open == OpenMode::Mapio {
                if w_sync { sys::open_sync(path, writable, o.unbuffered, o.write_through, ident).and_then(|f| preadv2_probe(f, &o.tuning)).map(Io::Sync) } else { sys::open_async(path, writable, o.unbuffered, o.write_through, ident).map(Io::Port) }
            } else {
                let (access, hint) = (open_access(o.tuning.open, w_spec.read_pct), open_random_hint(o.tuning.open));
                if w_sync { sys::open_sync_as(path, access, hint, o.unbuffered, o.write_through, ident).and_then(|f| preadv2_probe(f, &o.tuning)).map(Io::Sync) } else { sys::open_async_as(path, access, hint, o.unbuffered, o.write_through, ident).map(Io::Port) }
            }
        };
        let io = match opened {
            Ok(io) => io,
            Err(e) => {
                // Threads already started wait for `run`; stop them and close their handles before giving up.
                sh.flags.stop.store(true, Ordering::Relaxed);
                for h in handles {
                    let _ = h.join();
                }
                return Err(format!("Could not open the test file: {e}"));
            }
        };
        if let Io::Port(p) = &io {
            sys::set_flush_limit(p, o.flush_timeout_s);
            if sys::uring_state(p) == Some(false) {
                fallback_n += 1;
            }
        }
        let args = WorkerArgs { tid, independent_seq: spec.streams.is_some(), sh: sh.clone(), traffic_total: traffic_total.clone(), spec: w_spec, pattern: o.pattern.clone(), per_entry_stamp: o.per_entry_stamp, io, bs: w_bs, qd: w_qd, size, raw_base: o.raw_edge, threads, per_worker_bytes, seed: run_seed, pin: pins[tid as usize], replay: cursor.clone(), tuning: o.tuning, verify: verify.clone(), buf: o.buffers, numa_node: pin_node(o, pins[tid as usize]), perf_class: pin_class(o, pins[tid as usize]), trim_map: trim_map.clone() };
        stream_indices.push(stream_idx);
        match std::thread::Builder::new().spawn(move || worker(args)) {
            Ok(h) => handles.push(h),
            Err(e) => {
                sh.flags.stop.store(true, Ordering::Release);
                for h in handles { let _ = h.join(); }
                return Err(format!("cannot start worker: {e}"));
            }
        }
    }
    let probe_handle: Option<std::thread::JoinHandle<Option<super::result::Qd1ProbeStats>>> = if spec.qd1_probe && o.tuning.engine != Engine::Passthrough {
        let probe_io = if let Some((disk_no, ref exp_ser)) = o.physical {
            sys::open_physical_sync(disk_no, false, o.unbuffered, false, true, exp_ser).map(Io::Sync)
        } else if let Some(m) = &multi {
            // A multi-file row's probe reads the first file, which its workers also use.
            let (p, id) = m.of(0);
            sys::open_sync(p, false, o.unbuffered, false, *id).map(Io::Sync)
        } else {
            let ident = ident_opt.unwrap();
            sys::open_sync(path, false, o.unbuffered, false, ident).map(Io::Sync)
        };
        match probe_io {
            Ok(io) => {
                let sh_p = sh.clone();
                let raw_base = o.raw_edge;
                let probe_rwf = super::io_knobs::rwf_flags(&o.tuning);
                let probe_size = multi.as_ref().map_or(size, |m| m.each);
                std::thread::Builder::new().spawn(move || super::worker::run_qd1_probe(sh_p, io, probe_size, raw_base, run_seed, probe_rwf)).ok()
            }
            Err(_) => None,
        }
    } else {
        None
    };
    // Bin 0 starts when measuring starts: at the release of the workers, or at the end of the ramp.
    let start_measuring = || {
        let now = Instant::now();
        sh.flags.measure_ns.store(now.saturating_duration_since(sh.base).as_nanos() as u64, Ordering::Relaxed);
        now
    };
    let mut m0 = Instant::now();
    if ramp == 0 {
        m0 = start_measuring();
    }
    sh.flags.run.store(true, Ordering::Release);
    // How the ramp went, for the burst record: seconds, why it ended, and the bytes-per-second of each 100 ms bin it read.
    let mut ramp_run: Option<(f64, super::burst_protocol::RampEnd, Vec<f64>)> = None;
    let mut ramp_rate: Option<f64> = None;
    let mut not_recovered = false;
    let mut window_limit: Option<u64> = None;
    if ramp > 0 {
        let started = Instant::now();
        // The ramp is `ramp` seconds at least. A row with a settle cap (the burst protocol) then runs until its rate settles,
        // never past the cap; any other row runs exactly `ramp` seconds. The ramp's completions are in no bin and no floor.
        let mut tracker = super::burst_protocol::RampTracker::new(ramp, spec.ramp_cap_secs.unwrap_or(ramp), &bset);
        let mut fed = 0usize;
        // System CPU per 100 ms ramp bin, sampled like the window's (`cpu_q`): the watch skips a bin the host stalled.
        let mut ramp_sys_prev = sys::system_times();
        let mut ramp_cpu_q: std::collections::VecDeque<(usize, Option<f32>)> = std::collections::VecDeque::new();
        let mut ramp_cpu_upto = 0usize;
        let ramp_end = loop {
            std::thread::sleep(Duration::from_millis(50));
            if stop.load(Ordering::Relaxed) || sh.setup.lock().map(|g| g.is_some()).unwrap_or(false) {
                sh.flags.stop.store(true, Ordering::Relaxed);
                for h in handles {
                    let _ = h.join();
                }
                if let Some(e) = sh.setup.lock().ok().and_then(|g| g.clone()) {
                    return Err(format!("{}: {e}", spec.name));
                }
                return Err("stopped".into());
            }
            let ramp_bytes = sh.ramp_total().1;
            let ramp_done = (started.elapsed().as_millis() as u64 / (1000 / BINS_PER_S)) as usize;
            if ramp_done > ramp_cpu_upto {
                let now = sys::system_times();
                let v = match (ramp_sys_prev, now) {
                    (Some(a), Some(n)) => busy_pct(a, n).map(|p| (p * 10.0).round() as f32 / 10.0),
                    _ => None,
                };
                ramp_cpu_q.push_back((ramp_done, v));
                ramp_cpu_upto = ramp_done;
                if now.is_some() {
                    ramp_sys_prev = now;
                }
            }
            let end = tracker.observe(started.elapsed(), ramp_bytes);
            // The watch reads every ramp bin as it completes; a cliff in the ramp ends it (the row then runs its minimum window).
            if let Some(w) = watch.as_mut() {
                for i in fed..tracker.rates().len() {
                    let host_cpu = cpu_of(&mut ramp_cpu_q, i);
                    if let Some(c) = w.push_host(tracker.rates()[i], host_cpu) {
                        cliff = Some(c);
                    }
                }
                fed = tracker.rates().len();
            }
            if cliff.is_some() {
                break super::burst_protocol::RampEnd::Cliff;
            }
            if let Some(end) = end {
                break end;
            }
        };
        let ramp_secs = started.elapsed().as_secs_f64();
        m0 = start_measuring();
        sh.flags.measure.store(true, Ordering::Release);
        ramp_run = Some((ramp_secs, ramp_end, tracker.rates().to_vec()));
        if watch_on {
            ramp_rate = super::burst_protocol::settled_rate(tracker.rates(), &bset);
            // A settled ramp anchors the cliff reference at its settled rate (a start-up burst above it no longer sets the share).
            if ramp_end == super::burst_protocol::RampEnd::Settled {
                if let (Some(w), Some(r)) = (watch.as_mut(), ramp_rate) {
                    w.anchor(r);
                }
            }
            // After a recovery idle the runner gives the row the earlier settled rate of its shape; a ramp far below it means the
            // cache did not come back.
            if let Some(st) = ramp_rate {
                not_recovered = super::burst_protocol::is_not_recovered(st, spec.recovery_ref_bps, &bset);
            }
            // A cliff in the ramp or a row that did not recover measures its minimum window only.
            if cliff.is_some() || not_recovered {
                window_limit = Some(bset.min_window_secs);
            }
        }
    }
    // The runaway backstop: a time-only write row ends if it writes more than `backstop_factor` times what its
    // own ramp settled at over its own window. Never a refusal, never set on a row with a floor of its own.
    let backstop: Option<u64> = if watch_on && spec.max_bytes.is_none() && !needs_more && !until_stop {
        ramp_rate.and_then(|r| super::burst_protocol::backstop_bytes(r, secs, &bset))
    } else {
        None
    };
    let max_bytes_eff = spec.max_bytes.or(backstop);
    let start_wall = now_ms();
    let mut seen = 0usize;
    let mut aborted = false;
    let mut round_avgs: Vec<f64> = Vec::new();
    // Build list 17: the metric the steady verdict and stop rule judge (MB/s unless the row names another).
    let steady_metric: &str = spec.steady_metric.as_deref().unwrap_or("mbps");
    let mut judged: Vec<f64> = Vec::new();
    let mut round_start = 0usize;
    let mut steady: Option<bool> = spec.steady.map(|_| false);
    let mut steady_at = 0f64;
    let mut sys_prev = sys::system_times();
    // System CPU per bin: (end bin, value) runs not yet drained; every bin before `cpu_upto` has its value queued.
    let mut cpu_q: std::collections::VecDeque<(usize, Option<f32>)> = std::collections::VecDeque::new();
    let mut cpu_upto = 0usize;
    // The kept series and the pass's full-resolution series file (`timeline`).
    let mut dr = super::timeline::Drained::new();
    // Where the series goes if its own file cannot hold it: the run's folder, then MapIO's data folder (spilled to during
    // the pass when the in-memory copy grows large, else saved after it).
    dr.set_fallback_dirs(o.series_dir.as_deref().ok().map(Path::to_path_buf).into_iter().chain(super::timeline::fallback_series_dir()).collect());
    // Format 2: a mixed row's file also carries each bin's read bytes and requests.
    dr.split_rw = spec.read_pct > 0 && spec.read_pct < 100;
    dr.open_file(o.series_dir.as_deref().map_err(|e| e.as_str()), &series_file_name(&spec.name));
    loop {
        std::thread::sleep(Duration::from_millis(50));
        if stop.load(Ordering::Relaxed) {
            aborted = true;
            break;
        }
        if sh.errors.load(Ordering::Relaxed) > sh.error_budget || sh.setup.lock().map(|g| g.is_some()).unwrap_or(false) || sh.fatal.lock().map(|g| g.is_some()).unwrap_or(false) {
            break;
        }
        let el = m0.elapsed();
        let done = (el.as_millis() as u64 / (1000 / BINS_PER_S)) as usize;
        // System CPU: one value per bin, the busy share since the last sample (bins that ended since then share it).
        if done > cpu_upto {
            let now = sys::system_times();
            let v = match (sys_prev, now) {
                (Some(a), Some(n)) => busy_pct(a, n).map(|p| (p * 10.0).round() as f32 / 10.0),
                _ => None,
            };
            cpu_q.push_back((done, v));
            cpu_upto = done;
            if now.is_some() {
                sys_prev = now;
            }
        }
        // A bin is read once it has ended and every worker has published it (its horizon is past it). It is then final:
        // it goes to the kept series and the series file, and a second goes once all its bins have.
        let horizon = sh.progress.iter().map(|p| p.bin.load(Ordering::Acquire)).min().unwrap_or(u64::MAX);
        while seen + 1 < done && (seen as u64) < horizon {
            let (b, o) = (sh.bins.bytes_at(seen), sh.bins.ops_at(seen));
            tick(seen as f64 / BINS_PER_S as f64, b as f64 * BINS_PER_S as f64, o as f64 * BINS_PER_S as f64);
            // The bin's system CPU: the cliff watch skips a bin the host stalled (CPU over the stall line), the series keeps it.
            let host_cpu = cpu_of(&mut cpu_q, seen);
            if cliff.is_none() {
                if let Some(c) = watch.as_mut().and_then(|w| w.push_host(b as f64 * BINS_PER_S as f64, host_cpu)) {
                    cliff = Some(c);
                    cliff_in_window = true;
                }
            }
            dr.push_bin_rw(b, o, sh.bins.read_at(seen), host_cpu);
            seen += 1;
            if seen.is_multiple_of(BINS_PER_S as usize) {
                drain_sec(&sh.bins, &mut dr);
            }
        }
        if let Some(round) = spec.steady {
            let per = (round * BINS_PER_S) as usize;
            while per > 0 && seen >= round_start + per {
                let sum: u64 = (round_start..round_start + per).map(|i| sh.bins.bytes_at(i)).sum();
                round_avgs.push(sum as f64 * BINS_PER_S as f64 / per as f64);
                judged.push(round_value(&sh.bins, steady_metric, round_start, per));
                round_start += per;
                if steady == Some(false) && settled(&judged) {
                    steady = Some(true);
                    steady_at = round_start as f64 / BINS_PER_S as f64;
                }
            }
        }
        // Drained segments are dropped, except what the next steady round still reads.
        let keep_from = if spec.steady.is_some() { round_start.min(seen) } else { seen };
        sh.bins.release_before_sec(keep_from / BINS_PER_S as usize);
        #[cfg(test)]
        super::timeline::PEAK_SEGS.with(|c| c.set(c.get().max(sh.bins.live_segments())));
        if per_worker_bytes.is_some() || replay.is_some() {
            if sh.workers_done.load(Ordering::Acquire) >= threads as u64 || past_cap(el) {
                break;
            }
        } else {
            let (ops_now, bytes_now) = sh.progress_total();
            let secs_ok = !until_stop && el >= Duration::from_secs(secs);
            let ops_ok = spec.min_ops.is_none_or(|m| ops_now >= m);
            let bytes_ok = spec.min_bytes.is_none_or(|m| bytes_now >= m);
            let steady_ok = spec.steady.is_none() || steady == Some(true);
            let done = secs_ok && ops_ok && bytes_ok && steady_ok;
            // The runaway backstop (or a byte cap a caller set): the row ends here, whatever its window says.
            let at_byte_cap = max_bytes_eff.is_some_and(|m| bytes_now >= m);
            // A cliff seen in the window ends the row at once; a cliff in the ramp or a row that did not recover runs its
            // minimum window only.
            let limit_hit = window_limit.is_some_and(|l| el >= Duration::from_secs(l));
            if done || at_byte_cap || past_cap(el) || cliff_in_window || limit_hit {
                // Ended by a cap with a floor it named unmet: the window is short or the IO count low.
                floor_missed = !done && (!ops_ok || !bytes_ok || (at_byte_cap && !secs_ok));
                byte_capped = at_byte_cap && !done;
                break;
            }
        }
    }
    // The stop instant closes the measured window: elapsed time and achieved queue depth both end here.
    // A run bounded by its own work (split bytes, or a replay trace) ends at its last completion once every worker is done.
    let split_done = (per_worker_bytes.is_some() || replay.is_some()) && !aborted && sh.workers_done.load(Ordering::Acquire) >= threads as u64;
    let stop_at = window_end(sh.base, Instant::now(), split_done, sh.flags.measure_ns.load(Ordering::Acquire), sh.last_done_ns.load(Ordering::Acquire));
    sh.flags.stop_ns.store(sh.ns(stop_at), Ordering::Release);
    sh.flags.stop.store(true, Ordering::Relaxed);
    let end_wall = now_ms();
    let el = stop_at.saturating_duration_since(m0).as_secs_f64().max(0.001);
    let mut outs = Vec::with_capacity(handles.len());
    let mut crashed = false;
    for h in handles {
        match h.join() {
            Ok(w) => outs.push(w),
            Err(_) => {
                // A panic leaves requests unproven (IoMem leaks the memory), so a crashed worker counts as leaked.
                crashed = true;
                sh.io_error("A benchmark worker thread crashed".into());
            }
        }
    }
    if spec.fsync_at_close && spec.is_write_row() && o.physical.is_none() && !o.existing {
        let Some(ident) = ident_opt else {
            return Err(format!("{}: missing target identity for fsync_at_close.", spec.name));
        };
        // Every file the row wrote: the test file, or each file of a multi-file row.
        let targets: Vec<(&Path, sys::FileIdent)> = match &multi {
            Some(m) => m.files.iter().map(|(p, id)| (p.as_path(), *id)).collect(),
            None => vec![(path, ident)],
        };
        for (tp, tid) in targets {
            let f = sys::open_sync(tp, true, o.unbuffered, o.write_through, tid)
                .map_err(|e| format!("{}: fsync_at_close open failed: {e}", spec.name))?;
            f.sync_all().map_err(|e| format!("{}: fsync_at_close sync_all failed: {e}", spec.name))?;
        }
    }
    let leaked_workers = crashed || outs.iter().any(|w| w.leaked);
    let qd1_probe_res = probe_handle.and_then(|h| h.join().ok().flatten());
    let stream_results_res = spec.streams.as_ref().map(|streams| build_stream_results(streams, &stream_indices, &outs, el));
    // Every worker has ended: the rest of the bins are final. The series runs to the end of the measured window (empty
    // trailing bins included, as before) or to the last bin anything reached, whichever is later. Drained before any
    // failure return below, so a failed row's series file is whole too (format 2: it is named in the run's
    // `series_files`).
    let end_bin = sh.bins.len().max((el * BINS_PER_S as f64) as usize);
    while seen < end_bin {
        dr.push_bin_rw(sh.bins.bytes_at(seen), sh.bins.ops_at(seen), sh.bins.read_at(seen), cpu_of(&mut cpu_q, seen));
        seen += 1;
        if seen.is_multiple_of(BINS_PER_S as usize) {
            drain_sec(&sh.bins, &mut dr);
        }
    }
    if !seen.is_multiple_of(BINS_PER_S as usize) {
        drain_sec(&sh.bins, &mut dr);
    }
    dr.finish();
    // Windows passthrough rows: the run's IOCTL issue counts (summed by the workers); set on the row once it is built.
    #[cfg(windows)]
    let pt_issue_sum = pt.is_some().then(|| *sh.pt_issue.lock().unwrap_or_else(|e| e.into_inner()));
    // Every record of the pass reaches the file before the pass is judged; a log that cannot be written fails the pass.
    if let Some((log, _, _)) = &sh.error_log {
        if let Err(e) = log.flush() {
            sh.io_error(format!("The error log could not be written: {e}"));
        }
    }
    if let Some(e) = sh.setup.lock().ok().and_then(|g| g.clone()) {
        return Err(format!("{}: {e}{}", spec.name, if leaked_workers { RESTART_NOTE } else { "" }));
    }
    // A replay whose trace changed or failed to read during the row fails with that reason (before the request error it
    // caused, which only says the trace ran out).
    if let Some(e) = cursor.as_ref().and_then(|c| c.lock().ok().and_then(|g| g.error.clone())) {
        return Err(format!("{}: {e}{}", spec.name, if leaked_workers { RESTART_NOTE } else { "" }));
    }
    // A fatal fault fails the pass whatever the error budget says: it is not a request error.
    if let Some(f) = sh.fatal.lock().ok().and_then(|g| g.clone()) {
        return Err(format!("{}: {f}{}", spec.name, if leaked_workers { RESTART_NOTE } else { "" }));
    }
    let errors = sh.errors.load(Ordering::Relaxed);
    if errors > sh.error_budget {
        let first = sh.first_error.lock().ok().and_then(|g| g.clone()).unwrap_or_default();
        let budget = if sh.error_budget == 0 { String::new() } else { format!(" (error budget {} exceeded)", sh.error_budget) };
        return Err(format!("{}: {errors} I/O request{} failed{budget}, so the result was discarded. First: {first}.{}", spec.name, if errors == 1 { "" } else { "s" }, if leaked_workers { RESTART_NOTE } else { "" }));
    }
    // A stop keeps what was measured: the row is built from the window up to
    // the stop and flagged `stopped_partial`; the run then ends after it (`run_passes` and the row loop see the stop).
    // The CPU array ends at the last bin sampled during the pass, as before (no trailing empty entries).
    dr.cpu.truncate(cpu_upto);
    let late_bytes = sh.bins.late_bytes.load(Ordering::Relaxed);
    let late = late_bytes + sh.bins.late_ops.load(Ordering::Relaxed) + sh.bins.late_lat_ops.load(Ordering::Relaxed);
    let (sec_lat, sec_ns) = dr.lat_flat();
    // Build list 18: the first worker's final completion, seconds after the measured start (split-bytes rows only).
    let first_done = sh.first_done_ns.load(Ordering::Acquire);
    let first_done_s = (per_worker_bytes.is_some() && first_done != u64::MAX).then(|| first_done.saturating_sub(sh.flags.measure_ns.load(Ordering::Acquire)) as f64 / 1e9);
    // A flush test times write plus FlushFileBuffers from submit, i.e. per entry, so its queue depth is not judged;
    // neither is a lean pass (no latency) or a turnaround one (`Tuning`).
    let lat_stamp = lat_stamp_of(sync, o.per_entry_stamp, spec.flush, &o.tuning);
    let mut r = build_result(PassInput {
        spec,
        el,
        workers: outs,
        bins: std::mem::take(&mut dr.bytes),
        bin_ops: std::mem::take(&mut dr.ops),
        late_ops: sh.bins.late_ops.load(Ordering::Relaxed),
        point_bins: dr.factor,
        sec_span: dr.lat_factor,
        sec_total: dr.secs_in,
        late_bytes,
        lat_stamp,
        judge_qd: qd_judged(lat_stamp, spec.split_bytes, spec.flush),
        affinity: row_mode,
        affinity_start: o.affinity_start,
        affinity_note: row_note,
        pattern: &o.pattern,
        sys_cpu: std::mem::take(&mut dr.cpu),
        steady,
        steady_at,
        start_wall,
        end_wall,
        split: per_worker_bytes.is_some(),
        sec_lat,
        sec_ns,
        first_done_s,
    });
    r.qd1_probe = qd1_probe_res;
    r.stream_results = stream_results_res;
    if let Some(planned) = spec.burst_plan.as_ref() {
        // Burst protocol: the plan this row ran under and what this pass did (ramp read after measuring began, window from the row).
        let (ramp_ops, ramp_bytes) = sh.ramp_total();
        let (ramp_secs, ramp_end, ramp_series) = match ramp_run {
            Some((secs, end, series)) => (secs, end, series),
            None => (0.0, super::burst_protocol::RampEnd::Fixed, Vec::new()),
        };
        r.burst_run = Some(BurstRecord {
            planned: planned.clone(),
            actual: BurstActual {
                ramp_secs,
                ramp_end: ramp_end.as_str().into(),
                ramp_ops,
                ramp_bytes,
                ramp_series_bytes_per_s: ramp_series,
                window_secs: r.secs,
                ops: r.ops_r + r.ops_w,
                bytes: r.bytes_r + r.bytes_w,
                window_end: super::burst_protocol::window_end_label(floor_missed, byte_capped, cliff.is_some(), aborted).into(),
                cache_cliff: cliff.as_ref().map(|c| super::result::BurstCliff {
                    at_secs: c.at_bin as f64 / BINS_PER_S as f64,
                    row_bytes: c.bytes_before,
                    run_bytes: run_written_before.saturating_add(c.bytes_before),
                    post_cliff_bytes_per_sec: c.post_bytes_per_sec,
                    reference_bytes_per_sec: c.reference_bytes_per_sec,
                    share: bset.cliff_share,
                    ..Default::default()
                }),
                not_recovered,
                settled_bytes_per_sec: ramp_rate,
                backstop_bytes: backstop,
                host_stall_bins: watch.as_ref().map_or(0, |w| w.host_stall_bins() as u64),
            },
        });
        r.burst_row_state = row_state;
    }
    if aborted {
        r.flags.push(FLAG_STOPPED_PARTIAL.into());
    }
    if floor_missed && !aborted {
        r.flags.push(FLAG_FLOOR_NOT_REACHED.into());
    }
    if byte_capped && !aborted {
        r.flags.push(FLAG_WRITE_BYTE_CAP.into());
    }
    if cliff.is_some() {
        r.flags.push(FLAG_CACHE_CLIFF_REACHED.into());
    }
    if watch.as_ref().is_some_and(|w| w.host_stall_bins() > 0) {
        r.flags.push(super::result::FLAG_CLIFF_HOST_STALL_SKIPPED.into());
    }
    if not_recovered {
        r.flags.push(FLAG_NOT_RECOVERED.into());
    }
    if let Some(rp) = replay.as_ref() {
        // Ops completed in the measured window (a replay has no ramp, so that is every op the workers issued).
        let rep = super::trace::ReplayReport { format: rp.scan.format.clone(), timed: rp.scan.timed, traced_ops: rp.scan.ops, issued_ops: sh.progress_total().0 };
        if rep.truncated() {
            r.flags.push(FLAG_REPLAY_TRUNCATED.into());
        }
        if !rep.timed {
            r.flags.push(FLAG_REPLAY_UNTIMED.into());
        }
        r.replay = Some(rep);
    }
    if let (Some(dest), Some(rec)) = (record_to.as_deref(), sh.record.as_ref()) {
        // The recording was written as the row ran; this ends it (close record, flush) and reports a write that failed.
        let done = match rec.lock() {
            Ok(mut g) => g.finish().and_then(|_| g.get_ref().sync_all()
                .and_then(|_| crate::history_io::sync_parent(dest)).map_err(|e| e.to_string())),
            Err(_) => Err("the recording writer was poisoned".into()),
        };
        done.map_err(|e| format!("{}: could not write the recorded trace to {}: {e}", spec.name, dest.display()))?;
    }
    if late > 0 {
        // Cannot happen under the horizon rule; counted, never lost: the bytes are in the series tail.
        r.flags.push(FLAG_SERIES_LATE.into());
    }
    r.series_file = dr.file_name().map(String::from);
    let mut fallback_problem: Option<String> = None;
    if r.series_file.is_none() {
        // No file in the run's folder (none given, or it failed mid-pass): the in-memory copy of the whole series goes to
        // the run's folder under a new name, then to MapIO's data folder. Saved after the pass, so nothing is measured
        // by it.
        let run_dir = o.series_dir.as_deref().ok().map(Path::to_path_buf);
        match dr.save_fallback() {
            Ok((name, dir)) => {
                r.series_file_dir = (run_dir.as_ref() != Some(&dir)).then(|| dir.display().to_string());
                r.series_file = Some(name);
            }
            Err(why) => {
                fallback_problem = Some(why);
            }
        }
    }
    if r.series_file.is_some() {
        r.series_file_bins = Some(dr.bins_in as u64);
        r.series_file_secs = Some(dr.secs_in as u64);
    }
    if r.series_file.is_none() {
        // No series file holds the 100 ms points (the record keeps them in memory; the file is what the run asked for).
        r.flags.push(FLAG_SERIES_NOT_SAVED.into());
        let why = dr.file_problem.clone().unwrap_or_else(|| "no series file".into());
        r.series_not_saved = Some(match fallback_problem.take() {
            Some(f) => format!("{why}; fallback: {f}"),
            None => why,
        });
    }
    // Busy time and average access time for every row. Lean rows carry no latency, so no access time.
    {
        let (w0, w1) = sh.window();
        let busy_ns = sh.busy.busy_at(sh.ns(Instant::now()), w0, w1);
        let ops = r.ops_r + r.ops_w;
        let lean = o.tuning.stats == Stats::Lean;
        let fig = super::trace::busy_figures(busy_ns, r.bytes_r + r.bytes_w, ops, if lean { 0.0 } else { r.lat_avg_us * ops as f64 });
        r.busy_s = Some(fig.busy_s);
        r.busy_bps = fig.busy_bps;
        r.avg_access_us = if lean { None } else { fig.avg_access_us };
    }
    if spec.steady.is_some() {
        apply_steady_window(&mut r, &round_avgs, spec.steady.unwrap_or(1), &judged, steady_metric);
        r.steady_rule = Some(format!(
            "metric={steady_metric}; round_seconds={}; required_consecutive_rounds=5; range_pct_max=2; linear_trend_pct_max=1; cutoff_seconds={}",
            spec.steady.unwrap_or(1), spec.cap.filter(|seconds| *seconds > 0).map(|seconds| seconds.to_string()).unwrap_or_else(|| "none".into()),
        ));
        let strict_reached = steady == Some(true);
        r.strict_steady = Some(strict_reached);
        r.steady_stop_reason = Some(if strict_reached {
            "strict_reached"
        } else if aborted {
            "stopped"
        } else if errors > 0 {
            "error"
        } else {
            "strict_timeout"
        }.into());
    }
    // A ring that failed after its worker started shows only in the count taken when the workers ended.
    fallback_n = fallback_n.max(sh.ring_fallback.load(Ordering::Relaxed) as usize);
    let uring = if cfg!(unix) { Some(fallback_n == 0) } else { None };
    let lookaside = o.tuning.loop_mode == LoopMode::Lookaside;
    // Linux native AIO and preadv2 record their own engine names; a libaio port that could not be built never runs, so the
    // name is the engine that ran (no pread fallback is possible for these engines).
    let base = if pt.is_some() {
        super::nvme_passthrough::engine_label(lookaside)
    } else if !sync && o.tuning.engine == Engine::Ioring {
        "ioring"
    } else if !sync && o.tuning.engine == Engine::Libaio {
        if lookaside { "lookaside+libaio" } else { "libaio" }
    } else if sync && o.tuning.engine == Engine::Preadv2 {
        "preadv2"
    } else {
        engine_label(sync, lookaside, uring)
    };
    r.engine = Some(io_variant_label(base, &o.tuning));
    // DirectStorage rows run on MapIO's own engine: the engine above says which, and the flag says it was not the one asked.
    if spec.engine.as_deref() == Some("dstorage") {
        r.flags.push(FLAG_ENGINE_FALLBACK.into());
    }
    // The saved settings echo leaves out the burst plan: it holds this run's calibration, so two runs of one profile would differ
    // on it, and the comparison gates read every key of the echo. The plan is on the row's `burst_run`.
    r.test_spec = Some(TestSpec { burst_plan: None, ..spec.clone() });
    if spec.seq && per_worker_bytes.is_none() {
        r.seq_end = Some(sh.next_seq.0.load(Ordering::Relaxed));
    }
    r.buffer_placement = placement_text(o.buffers);
    if !sync && fallback_n > 0 && !r.flags.iter().any(|f| f == FLAG_ENGINE_FALLBACK) {
        r.flags.push(FLAG_ENGINE_FALLBACK.into());
    }
    if leaked_workers {
        r.flags.push(FLAG_BUFFERS_LEAKED.into());
    }
    if o.physical.is_some() && spec.read_pct > 0 {
        r.flags.push("reads_may_be_synthetic".into());
    }
    if !o.unbuffered {
        r.flags.push(FLAG_BUFFERED_IO.into());
    }
    if o.tuning.stats == Stats::Lean {
        r.flags.push(FLAG_LATENCY_NOT_MEASURED.into());
    }
    if oversub {
        r.flags.push(FLAG_L3_OVERSUBSCRIBED.into());
    }
    push_target_flags(&mut r.flags, exclusive, o.physical.is_some(), o.volumes_checked);
    if r.trim_mix.as_ref().is_some_and(|m| m.reads_of_trimmed > 0) {
        r.flags.push(FLAG_READS_OF_TRIMMED.into());
    }
    if trim.as_ref().and_then(|t| t.idle_wait.as_ref()).is_some_and(|w| w.outcome.is_unproven()) {
        r.flags.push(FLAG_DRIVE_NOT_QUIET.into());
    }
    r.trim = trim;
    if let Some(v) = &verify {
        r.verify = Some(v.report());
    }
    r.error_budget = spec.error_budget;
    if o.tuning.engine == Engine::Passthrough && super::nvme_passthrough::passthrough_not_overlapped(cfg!(windows), spec.threads, spec.qd) {
        r.flags.push(FLAG_PASSTHROUGH_NOT_OVERLAPPED.into());
    }
    #[cfg(windows)]
    if let Some(st) = pt_issue_sum {
        let not_overlapped = st.verdict(spec.qd);
        let ser = super::nvme_passthrough::windows_serialized_note(spec.threads, spec.qd);
        if ser.is_some() {
            r.flags.push(FLAG_PASSTHROUGH_WINDOWS_SERIALIZED.into());
        }
        let note = match (not_overlapped, ser) {
            (Some(a), Some(b)) => Some(format!("{a} {b}")),
            (a, b) => a.or(b),
        };
        r.passthrough_issue = Some(PassthroughIssue { pending: st.pending, done_in_call: st.done_in_call, note });
    }
    if errors > 0 {
        // Within the budget: the pass ran and its failures are kept and flagged, never a headline. Every one is in the
        // run's error log file; the row carries the newest few for the UI.
        r.errors_tolerated = errors;
        r.failed_requests = sh.recent_failures.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
        r.error_log_file = sh.error_log.as_ref().and_then(|(log, _, _)| log.file_name());
        r.flags.push(FLAG_ERRORS_TOLERATED.into());
        r.flags.sort();
        r.flags.dedup();
    }
    Ok(r)
}

/// Whether a run waits at its outside start gate before it takes a raw disk (the volume locks, the Linux exclusive open and
/// the offline step). Stub: `false` until the gate moves.
pub(super) fn gate_precedes_hold(is_physical: bool) -> bool {
    is_physical
}

/// Why a run that waited out its start wait limit did not start.
pub(super) fn gate_timeout_message(g: &control::Gate) -> String {
    format!("Not started: no start signal within {} s (the start wait limit); no test ran.", g.limit_s().unwrap_or(0))
}

/// No size limit on a row's buffers: an allocation the machine cannot make is reported when the
/// buffers are made (`worker::make_bufs`), not refused up front. Kept as the one place the row check calls.
pub(super) fn buffer_check(_name: &str, _bs: u64, _qd: u32, _threads: u32) -> Result<(), String> {
    Ok(())
}

/// A sweep's whole-plan check, before its first row runs: every row the plan can reach must pass the same checks its
/// own run makes (the row refusals, the block size against the file, the buffer check). `None` = the plan may run.
pub(super) fn sweep_plan_refusal(cfg: &BenchConfig, plan: &SweepPlan, size: u64, is_physical: bool) -> Option<String> {
    let base = cfg.tests.first()?;
    for t in super::sweep::planned_rows(base, plan) {
        if let Some(e) = row_refusal(&t, cfg, is_physical) {
            return Some(e);
        }
        if let Err(e) = check_block_size(&t.name, t.bs, size) {
            return Some(e);
        }
        if let Err(e) = buffer_check(&t.name, t.bs, t.qd, t.threads) {
            return Some(e);
        }
    }
    None
}

/// The rows a run can reach: the test rows, plus every row a sweep plans from its base row. The run-wide checks that
/// need the built options (pinning, buffer placement) take these, so a sweep step is never first refused mid-sweep.
pub(super) fn pre_run_rows(cfg: &BenchConfig) -> Vec<TestSpec> {
    let mut rows = cfg.tests.clone();
    if let (Some(plan), Some(base)) = (&cfg.sweep, cfg.tests.first()) {
        rows.extend(super::sweep::planned_rows(base, plan));
    }
    // A burst drive map run's recovery gaps (idle + TRIM of the file) are checked with the rows, before any I/O.
    rows.extend(drive_map_recovery_rows(cfg));
    rows
}

/// A burst row that ended below a floor it named (`floor_not_reached`), at a cache cliff (`cache_cliff_reached`) or without its
/// cache back (`not_recovered`) is not a clean window: the row is kept, flagged (the flag makes it unrankable, verdict
/// "partial") and the run goes on with its later rows. This names such rows, in run order;
/// a run with any is marked partial (`BenchRun::partial_rows`). Outside the burst protocol the flag is a note. Pure.
pub(super) fn burst_partial_rows(burst_protocol: bool, results: &[TestResult]) -> Vec<String> {
    if !burst_protocol {
        return Vec::new();
    }
    results.iter().filter(|r| r.flags.iter().any(|f| f == FLAG_FLOOR_NOT_REACHED || f == FLAG_CACHE_CLIFF_REACHED || f == FLAG_NOT_RECOVERED)).map(|r| r.name.clone()).collect()
}

/// Burst protocol, once per run after the test file is prepared and before the first row. There is no calibration burst and no
/// write budget: every row is a time-based burst row (`burst_protocol::apply_to_test`: the ramp, the window, the settings
/// the run reads), the row checks and the buffer and knob checks run before any I/O, and a drive map run gets its recovery
/// idles by write time (`drive_map::schedule_by_time`). Nothing here refuses or shortens a run for bytes, time, I/O count,
/// file size or drive serial. Returns the run's passes and gap (the config's own) and the drive map's skipped cells.
pub(super) fn burst_plan_rows(rows: &mut Vec<TestSpec>, cfg: &BenchConfig, size: u64, logical_sector: Option<u64>, is_physical: bool) -> Result<(u32, u64, Vec<String>), String> {
    use super::burst_protocol as bp;
    cfg.burst_settings.validate()?;
    // Drive map: a cell whose block is smaller than the drive's logical sector is skipped, with its reason,
    // before any I/O on it. An unknown sector size (`None`) skips nothing.
    let mut skipped: Vec<String> = Vec::new();
    let drive_map = cfg.method.as_deref() == Some(super::method::DRIVE_MAP_ID);
    if drive_map {
        let cells: Vec<super::drive_map::Cell> = rows.iter().map(super::drive_map::Cell::of).collect();
        let (keep, reasons) = super::drive_map::sector_partition(&cells, logical_sector);
        if !reasons.is_empty() {
            if !keep.iter().any(|k| *k) {
                return Err("Refused: drive map: no cell's block fits the drive's logical sector size; nothing can run.".into());
            }
            let mut idx = 0usize;
            rows.retain(|_| {
                let k = keep[idx];
                idx += 1;
                k
            });
            skipped = reasons;
        }
    }
    if drive_map {
        // Repeats and rotation (drive map, 2026-12-15): the whole matrix runs `drive_map_repeats` times, rotated when asked.
        // Expanded here, before the refusals below and the recovery schedule, so every repeat passes the same checks as one
        // pass and the recovery gaps fall across repeat boundaries too. One pass is the default: the order, tagged 0.
        if let Some(e) = super::method::drive_map_refusal(cfg) {
            return Err(e);
        }
        *rows = super::drive_map::expand_repeats(rows.as_slice(), cfg.drive_map_repeats, cfg.drive_map_rotate);
    }
    if let Some(e) = burst_pre_run_refusal(rows, cfg, size, is_physical) {
        return Err(e);
    }
    let settle = !super::method::is_parity_method(cfg.method.as_deref());
    let (passes, gap) = (cfg.repeat.max(1), cfg.gap_ms);
    for t in rows.iter_mut() {
        bp::apply_to_test(t, settle, cfg.secs, &cfg.burst_settings);
        t.burst_plan = Some(bp::planned_record(t, passes, gap, Vec::new()));
    }
    // A drive map run takes a recovery idle (and a TRIM with the operator's opt-in) once its planned write time reaches the
    // setting. Any other run has no scheduled recovery; a cache cliff adds one at run time for every run.
    if drive_map {
        let cells: Vec<super::drive_map::Cell> = rows.iter().map(super::drive_map::Cell::of).collect();
        let secs: Vec<u64> = rows.iter().map(|t| if t.read_pct < 100 { bp::row_write_secs(t).saturating_mul(passes as u64) } else { 0 }).collect();
        let steps = super::drive_map::schedule_by_time(&cells, &secs, cfg.burst_settings.recovery_after_write_secs).map_err(|e| format!("Refused: burst protocol: recovery schedule: {e}."))?;
        *rows = super::drive_map::insert_recovery(rows, &steps, cfg.drive_map_trim_opt_in, cfg.burst_settings.recovery_idle_s);
    }
    // Every row as it will run, recovery gaps included, passes the row checks before the first row runs.
    for t in rows.iter() {
        if let Some(e) = row_refusal(t, cfg, is_physical) {
            return Err(e);
        }
        check_knobs(t, &cfg.tuning, cfg.sync_q1)?;
    }
    Ok((passes, gap, skipped))
}

/// The drive capacity a burst plan once chose its fast-cache table entry from: a raw target's size, else the Identify
/// controller's total NVM capacity from the run's drive snapshot, else (a file target) the size of the whole physical disk the file
/// lives on (`file_disk_bytes`, 0 = unknown; never a volume or partition size). No plan or refusal reads it any more; it stays,
/// with the disk-size helpers behind `file_disk_bytes` (`disk_identity::disk_bytes_for_letter`, `manifest::linux_disk_bytes_from`),
/// for the run state record's whole-disk size. Pure.
pub(super) fn burst_capacity(raw_bytes: u64, probe: Option<&super::probe_record::ProbeSnapshot>, file_disk_bytes: u64) -> Option<u64> {
    if raw_bytes > 0 {
        return Some(raw_bytes);
    }
    let identify = probe.and_then(|p| p.identify.as_ref()).and_then(|i| u64::try_from(i.tnvmcap).ok()).filter(|c| *c > 0);
    identify.or(Some(file_disk_bytes).filter(|c| *c > 0))
}

/// Every refusal of a burst plan, in one place, before any I/O: the settings, then per row the row checks (ramp and window
/// minimums, the read span, the row's own fields), the block size against the file, the buffer check and the knobs. `None` = the
/// plan may go on. These check the user's numbers and the run's own buffers; none looks at bytes, time, I/O count, file size or
/// the drive's serial. Pure.
pub(super) fn burst_pre_run_refusal(rows: &[TestSpec], cfg: &BenchConfig, size: u64, is_physical: bool) -> Option<String> {
    if let Err(e) = cfg.burst_settings.validate() {
        return Some(e);
    }
    for t in rows {
        if let Some(e) = row_refusal(t, cfg, is_physical) {
            return Some(e);
        }
        if let Err(e) = check_block_size(&t.name, t.bs, size) { return Some(e); }
        if let Err(e) = buffer_check(&t.name, t.bs, t.qd, t.threads) { return Some(format!("Refused: {e}")); }
        if let Err(e) = check_knobs(t, &cfg.tuning, cfg.sync_q1) { return Some(e); }
    }
    None
}

/// The drive map's recovery rows (idle + TRIM of the file) for a burst drive map run; none for any other run. Their checks
/// run in the pre-run pass, before any I/O, with the same refusals as a row.
pub(super) fn drive_map_recovery_rows(cfg: &BenchConfig) -> Vec<TestSpec> {
    if cfg.burst_protocol && cfg.method.as_deref() == Some(super::method::DRIVE_MAP_ID) {
        super::drive_map::recovery_steps(cfg.drive_map_trim_opt_in, cfg.burst_settings.recovery_idle_s)
    } else {
        Vec::new()
    }
}

/// Every refusal for one row, before any I/O on it: the pre-run check of the base rows, and again for each row a sweep
/// makes. `None` = the row may run.
pub(super) fn row_refusal(t: &TestSpec, cfg: &BenchConfig, is_physical: bool) -> Option<String> {
    // The NVMe per-queue maximum (queue entries) is the one queue-depth limit; threads have none.
    if t.qd > spec::NVME_QUEUE_MAX_ENTRIES {
        return Some(format!("Refused: {}: queue depth {} is above {}, the NVMe per-queue maximum.", t.name, t.qd, spec::NVME_QUEUE_MAX_ENTRIES));
    }
    // Unknown kinds first; a phase step is judged on its own rules, because the I/O row checks below (block size,
    // queue depth, knobs) do not describe an idle, a TRIM or a SPRandom step.
    if let Some(e) = spec::step_kind_refusal(t) { return Some(e); }
    if t.is_phase_step() { return phase_step_refusal(t, cfg, is_physical); }
    if t.cipher.is_some() {
        if let Some(reason) = super::cipher_bench::refusal(t, cfg, is_physical) { return Some(reason.into()); }
    }
    if let Some(depth) = t.shared_qd {
        let slots = t.streams.as_ref().map_or(u64::from(t.threads) * u64::from(t.qd), |v| {
            v.iter().fold(0u64, |n, st| n.saturating_add(u64::from(st.threads) * u64::from(st.qd)))
        });
        if depth == 0 || u64::from(depth) > slots || t.replay_trace.is_some() || cfg.verify.is_on() || t.qd1_probe
            || cfg.burst_protocol || t.trim_mix_pct.is_some() || cfg.sync_q1 || t.mmap_read || t.gpu_direct {
            return Some("Shared QD needs queued I/O, a depth from 1 to the total worker slots, and no replay, verify, side probe, burst protocol, TRIM mix, mmap or GPU Direct.".into());
        }
    }
    if t.flush_bytes.is_some() || t.flush_ms.is_some() {
        if !cfg.sync_q1 || t.qd != 1 || t.read_pct == 100 || t.streams.is_some() || t.flush || t.fsync_every.is_some()
            || t.flush_ms == Some(0) || t.flush_bytes == Some(0) || t.flush_bytes.is_some() == t.flush_ms.is_some()
            || t.replay_trace.is_some() || is_physical || t.mmap_read || t.gpu_direct || cfg.burst_protocol {
            return Some("Periodic flush requires a writable test file, blocking QD1 and one positive byte or time interval per worker.".into());
        }
    }
    if t.dist.as_deref().is_some_and(|d| d.trim() == "paired-copy") {
        if t.dist.as_deref() != Some("paired-copy") || is_physical || cfg.target.as_ref().is_some_and(|t| matches!(t, BenchTarget::ExistingFile { .. }))
            || !cfg.sync_q1 || t.qd != 1 || t.threads != 1 || t.read_pct != 50 || t.seq || t.no_repeat
            || cfg.verify.is_on() || cfg.sweep.is_some() || cfg.burst_protocol || t.streams.is_some() || t.replay_trace.is_some()
            || t.align.is_some() || t.range_mb.is_some() || t.offset_mb.is_some() || t.size_mix.is_some() || t.file_count.unwrap_or(1) != 1
            || t.refill_pct.is_some() || t.dedupe_pct.is_some() || t.compress_pct.is_some() || t.trim_mix_pct.is_some()
            || t.effective_trim_space_pct().is_some() || t.error_budget.unwrap_or(0) > 0 || t.bs < 512 || test_bytes(cfg.size_mb) / t.bs < 2 {
            return Some("Linked copy requires a new test file with two blocks or more, blocking QD1, one worker, fixed size, 50% reads and no verification, TRIM, replay, sweep, offset, data modifiers or error budget.".into());
        }
    }
    // Burst protocol: the floors a row must name (ramp, window, IO count, read span) before any I/O.
    // Burst protocol: the ramp and window minimums and the read span, before any I/O. No I/O, byte or time limit on the drive.
    if cfg.burst_protocol {
        if let Err(e) = cfg.burst_settings.validate() { return Some(e); }
        if let Some(e) = super::burst_protocol::check_row_floors(t, cfg.secs, cfg.size_mb, &cfg.burst_settings) { return Some(e); }
    }
    // A drive map cell is checked by the buffer check here, before any I/O, as `run_test` will check it per worker
    // (threads 1); an 8 MiB Q512 cell used to pass and fail only after the test file was written.
    if cfg.method.as_deref() == Some(super::method::DRIVE_MAP_ID) {
        if let Err(e) = buffer_check(&t.name, t.bs, t.qd, 1) { return Some(format!("Refused: {e}")); }
    }
    // A workload row's pre-test pause (`delay_s`) has no cap on a raw target either.
    if t.read_pct > 100 { return Some(format!("Refused: {}: read share {}% is above 100.", t.name, t.read_pct)); }
    if t.bs > u32::MAX as u64 { return Some(format!("{}: block size exceeds the I/O request field", t.name)); }
    if let Some(streams) = &t.streams {
        if streams.is_empty() { return Some(format!("Refused: {}: streams must not be empty.", t.name)); }
        if t.replay_trace.is_some() || t.size_mix.is_some() || t.split_bytes {
            return Some(format!("Refused: {}: streams cannot be combined with trace replay, size_mix or split_bytes.", t.name));
        }
        for st in streams {
            if let Some(rate) = st.rate_mbps {
                if cfg.tuning.clock == spec::Clock::Batch || t.burst.is_some() || t.think_us.is_some() {
                    return Some(format!("{}: stream pacing requires submit timestamps without burst or think time", st.name));
                }
                if !rate.is_finite() || rate <= 0.0 || rate > 1e9 || t.rate_mbps.is_some() || t.rate_iops.is_some() {
                    return Some(format!("{}: use a positive stream rate up to 1e9 MB/s without a row rate", st.name));
                }
            }
            if t.read_pct == 100 && st.read_pct < 100 {
                return Some(format!("{}: a read-only parent cannot contain a writing stream", t.name));
            }
            if st.bs > u32::MAX as u64 || st.qd > spec::NVME_QUEUE_MAX_ENTRIES {
                return Some(format!("{}: stream block size or queue depth exceeds the engine field width", st.name));
            }
            if cfg.verify.is_on() && (st.bs % verify::UNIT as u64 != 0 || st.read_pct != t.read_pct) {
                return Some(format!("{}: verification needs whole 4 KiB blocks and the same direction in every stream", st.name));
            }
            if st.read_pct > 100 { return Some(format!("Refused: {} stream {}: read share {}% is above 100.", t.name, st.name, st.read_pct)); }
            if st.bs < 512 || st.bs % 512 != 0 { return Some(format!("Refused: {} stream {}: block size {} must be a multiple of 512.", t.name, st.name, st.bs)); }
            if st.qd == 0 || st.threads == 0 { return Some(format!("Refused: {} stream {}: qd and threads must be at least 1.", t.name, st.name)); }
        }
    }
    if t.read_pct == 100 && (t.flush || t.fsync_every.unwrap_or(0) > 0 || t.fsync_at_close) { return Some(format!("Refused: {}: a flush, fsync or fsync_at_close on an all-read test does nothing; remove it or add writes.", t.name)); }
    if t.mmap_read && (t.read_pct < 100 || is_physical) { return Some(format!("Refused: {}: mmap_read is read-only on file targets.", t.name)); }
    let is_existing_target = matches!(cfg.target, Some(BenchTarget::ExistingFile { .. }));
    if let Some(fc) = t.file_count {
        if fc == 0 { return Some(format!("Refused: {}: file_count must be at least 1.", t.name)); }
        if is_physical || is_existing_target { return Some(format!("Refused: {}: multi-file (file_count) applies to created file targets only.", t.name)); }
        if fc > 1 {
            // Each file is the run's test size divided by the count; a block must fit in one.
            let each = multi_file_bytes(test_bytes(cfg.size_mb), fc, t.bs);
            if each < t.bs.max(1) {
                return Some(format!("Refused: {}: {fc} files of the {} MB test are smaller than one {} block; use fewer files or a larger test size.", t.name, cfg.size_mb, human(t.bs)));
            }
            // These read or write by offset in one file (a verify map, a trimmed-block map, a trace's offsets): with the
            // offsets spread over several files they would describe the wrong data.
            let one_file = [("data verification", cfg.verify.is_on()), ("trace replay", t.replay_trace.is_some()), ("trace recording", t.record_trace.is_some()), ("TRIM share or TRIM mix", t.effective_trim_space_pct().is_some_and(|p| p > 0) || super::trim_map::needs_map(t))];
            if let Some((what, _)) = one_file.iter().find(|(_, on)| *on) {
                return Some(format!("Refused: {}: {what} works on one test file; it cannot be combined with file_count {fc}.", t.name));
            }
        }
    }
    if let Some(hs) = t.hot_shift_s {
        if hs == 0 || t.seq { return Some(format!("Refused: {}: hot_shift_s must be at least 1 s on a random row.", t.name)); }
    }
    let gpu_opt_in = std::env::var("MAPIO_GPU_DIRECT_ENABLE").ok().as_deref() == Some("1");
    if let Some(e) = spec::gpu_direct_refusal(t, cfg.tuning.engine, is_physical, gpu_opt_in) { return Some(e); }
    if let Some(e) = spec::zero_rate(t) { return Some(format!("{}: {e}", t.name)); }
    if let Some(e) = spec::clock_batch_conflict(&cfg.tuning, t) { return Some(format!("{}: {e}", t.name)); }
    if let Some(e) = spec::sync_path_conflict(&cfg.tuning, use_sync(cfg.sync_q1, t.qd.max(1) as usize)) { return Some(format!("{}: {e}", t.name)); }
    if let Err(e) = io_knobs_check(t, &cfg.tuning, cfg.sync_q1, cfg.unbuffered, is_physical) { return Some(e); }
    if let Err(e) = check_knobs(t, &cfg.tuning, cfg.sync_q1) { return Some(e); }
    let is_existing_target = matches!(cfg.target, Some(BenchTarget::ExistingFile { .. }));
    let target_bytes = if is_existing_target { 0 } else { test_bytes(cfg.size_mb) };
    if let Err(e) = check_record(t, is_physical, is_existing_target, None, cfg.trace_dir.as_deref()) { return Some(e); }
    if let Err(e) = verify::check_target(cfg.verify, is_physical) { return Some(e); }
    if let Err(e) = verify::check_sprandom(cfg.verify, cfg.sprandom) { return Some(e); }
    // The offset step, as offsets::active_range computes it (align or the block size, at least 512 bytes).
    if let Err(e) = verify::check_grid(cfg.verify, t.align.unwrap_or(t.bs).max(512)) { return Some(e); }
    let (threads, inflight) = if let Some(streams) = &t.streams {
        let Some(total) = streams.iter().try_fold(0u32, |n, s| n.checked_add(s.threads)) else {
            return Some(format!("{}: stream thread count overflow", t.name));
        };
        // With the total fitting u32 and each queue at most 65536 entries the sum fits u64.
        (total, streams.iter().map(|s| u64::from(s.threads) * u64::from(s.qd)).sum())
    } else {
        (t.threads, u64::from(t.qd.max(1)) * u64::from(t.threads.max(1)))
    };
    if let Err(e) = verify::check_settings(cfg.verify, &verify::VerifyCheck { name: &t.name, read_pct: t.read_pct, inflight, bs: t.bs, dedupe_pct: t.dedupe_pct.unwrap_or(0), pattern: &cfg.pattern, trim_pct: t.trim_pct.unwrap_or(0), existing: is_existing_target, target_bytes, threads, verify_ram_pct: cfg.verify_ram_pct.unwrap_or(verify::DEFAULT_VERIFY_RAM_PCT) }) { return Some(e); }
    if is_physical && t.trim_pct.unwrap_or(0) > 0 { return Some(format!("Refused: {}: TRIM percent applies to the test file only; a raw device is not trimmed by the benchmark.", t.name)); }
    // Read-back verification checks each block against the stamp its last write left: a TRIM in the mix deallocates
    // blocks, a size mix writes partial blocks and a refill rewrites the data after the stamp, so none can be verified.
    if cfg.verify != verify::VerifyMode::Off && (t.trim_mix_pct.unwrap_or(0) > 0 || t.size_mix.is_some() || t.refill_pct.unwrap_or(0) > 0) {
        return Some(format!("Refused: {}: read-back verification cannot run with TRIM, a size mix or a refill on the row; turn verification off or remove the knob.", t.name));
    }
    if let Some(e) = spec::passthrough_row_refusal(&cfg.tuning, t, cfg.sync_q1, cfg.write_through) { return Some(e); }
    if is_physical && t.trim_mix_pct.unwrap_or(0) > 0 { return Some(format!("Refused: {}: TRIM in the mix applies to the test file only; raw-device TRIM in the mix is not built, and the raw write gates do not enable it.", t.name)); }
    // The fixed-content patterns cannot carry a refill; refused here, before the test file is filled, not per row later.
    if let Some(why) = super::worker::refill_pattern_refusal(&cfg.pattern, t.refill_pct) { return Some(format!("Refused: {}: {why}.", t.name)); }
    // A row that trims and reads keeps a trimmed-block map over the test file; one that would be too large is refused now.
    if let Some(e) = super::trim_map::trim_map_refusal(t, test_bytes(cfg.size_mb)) { return Some(e); }
    if t.fsync_every.unwrap_or(0) > 0 && !use_sync(cfg.sync_q1, t.qd.max(1) as usize) {
        return Some("Fsync N requires the blocking QD1 path.".into());
    }
    if let Some(b) = t.error_budget {
        if is_physical { return Some(format!("Refused: {}: an error budget cannot run on a raw device: a failed write there must stop the run.", t.name)); }
        if b > 0 && cfg.error_log_dir.is_none() { return Some(format!("Refused: {}: an error budget needs a folder for the error log, which holds every tolerated failure; this caller gave none.", t.name)); }
    }
    None
}

/// Waits `secs` seconds with no host I/O (PTS HIR idle, 11.2 4.1). Checks the stop flag every 100 ms; Err("stopped") when a
/// stop arrives first.
fn pts_idle_wait(secs: u64, stop: &AtomicBool) -> Result<(), String> {
    let end = spec::deadline_after(Duration::from_secs(secs));
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        match end {
            Some(end) => {
                let now = std::time::Instant::now();
                if now >= end {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(100).min(end - now));
            }
            // Past the range of an Instant: no deadline; only the stop flag ends the wait.
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Refusals for a phase step (`TestSpec::step_kind` sprandom, trim or idle), before any I/O. Pure: no file, no device.
/// The I/O row checks do not run for these rows, so every rule a step needs is here.
pub(super) fn phase_step_refusal(t: &TestSpec, cfg: &BenchConfig, is_physical: bool) -> Option<String> {
    let n = &t.name;
    // A pre-test pause is a workload-row setting; only an idle step's duration is `delay_s`. Refused for every other kind
    // before any lock or wait (also in spec.rs `phase_step_allowed_keys`; this is the backstop).
    if !t.is_idle_step() && t.delay_s.is_some() {
        return Some(format!("Refused: {n}: delay_s is only read on an idle step (its duration) or a workload row (a pause before it); this {} step carries it. Remove delay_s.", t.kind()));
    }
    if t.is_idle_step() {
        // The duration is `delay_s` only: `secs` defaults to the run's per-test time, so it would be a different setting.
        let s = t.delay_s.unwrap_or(0);
        if s == 0 {
            return Some(format!("Refused: {n}: an idle step needs a duration of 1 s or more (delay_s); got {s}."));
        }
        return None;
    }
    if t.is_sprandom() {
        if let Err(e) = verify::check_sprandom(cfg.verify, true) { return Some(e); }
        if !is_physical && matches!(cfg.target, Some(BenchTarget::ExistingFile { .. })) {
            return Some(format!("Refused: {n}: a SPRandom step rewrites the whole file, and an existing file is never written."));
        }
        let op = t.spr_op.unwrap_or(0.15);
        if !op.is_finite() || !(0.01..=0.99).contains(&op) {
            return Some(format!("Refused: {n}: SPRandom OP ratio {op} is outside 0.01 to 0.99 (no silent clamp)."));
        }
        let regions = t.spr_num_regions.unwrap_or(100);
        let cache_mb = t.spr_cache_mb.unwrap_or(0);
        // A file target's size is known now. A raw target's size is read after its identity read, in `raw_sprandom_refusal`.
        let checked = if is_physical {
            super::offsets::spr_regions_refusal(regions)
        } else {
            super::offsets::sprandom_refusal(test_bytes(cfg.size_mb), op, regions, cache_mb, sys::available_physical_memory())
        };
        return checked.map(|e| format!("Refused: {n}: {e}."));
    }
    if t.is_trim_step() {
        if is_physical { return Some(format!("Refused: {n}: a TRIM step applies to the test file only; a raw device is never trimmed by the benchmark.")); }
        if matches!(cfg.target, Some(BenchTarget::ExistingFile { .. })) { return Some(format!("Refused: {n}: a TRIM step never runs on an existing file.")); }
        if cfg.verify.is_on() { return Some(format!("Refused: {n}: a TRIM step cannot run with read-back verification; turn verification off.")); }
        if t.trim_opt_in != Some(true) { return Some(format!("Refused: {n}: a TRIM step needs the explicit TRIM opt-in (trim_opt_in on the row); no TRIM is sent without it.")); }
        let pct = t.trim_pct.unwrap_or(0);
        if !(1..=100).contains(&pct) { return Some(format!("Refused: {n}: a TRIM step needs trim_pct from 1 to 100; got {pct}.")); }
        return None;
    }
    // step_kind_refusal names unknown kinds first; this is the backstop, so a kind is never read as nothing.
    Some(format!("Refused: {n}: unknown step kind; no step ran."))
}

/// The ordered row plan of a run that has a phase step (`BenchRun::row_plan`, and the journal's Started record); empty for a
/// run without one, so legacy records are unchanged. Pure.
pub(super) fn planned_rows(tests: &[TestSpec]) -> Vec<super::result::PlannedRow> {
    if !tests.iter().any(|t| t.is_phase_step()) {
        return Vec::new();
    }
    tests.iter().enumerate().map(|(index, t)| super::result::PlannedRow { index, name: t.name.clone(), step_kind: t.kind().to_string() }).collect()
}

/// Journal policy for a destructive phase step (sprandom or trim): it does not start while the
/// run's journal has a fault, because its evidence would not be durable. Idle steps and workload rows are not refused here.
/// `journal_fault` is the run's first journal error, if any (a journal that never started counts). Pure.
pub(super) fn phase_journal_refusal(t: &TestSpec, journal_fault: Option<&str>) -> Option<String> {
    let fault = journal_fault?;
    if !(t.is_sprandom() || t.is_trim_step()) {
        return None;
    }
    Some(format!("Refused: {}: the run journal is not durable ({fault}); a {} step changes the test file and does not start without its durable record. The step did not run.", t.name, t.kind()))
}

/// The parameters a phase step runs with, as text for its record.
pub(super) fn phase_params(t: &TestSpec) -> String {
    if t.is_idle_step() {
        format!("delay_s={}", t.delay_s.unwrap_or(0))
    } else if t.is_sprandom() {
        format!("spr_op={} spr_num_regions={} spr_cache_mb={}", t.spr_op.unwrap_or(0.15), t.spr_num_regions.unwrap_or(100), t.spr_cache_mb.unwrap_or(0))
    } else if t.is_trim_step() {
        format!("trim_pct={}", t.trim_pct.unwrap_or(0))
    } else {
        String::new()
    }
}

/// Whether a run writes to its target: the run-level SPRandom setting, verify, a SPRandom step, or a row that writes. A
/// phase step's `read_pct` is not read, so an idle or trim step never makes a read run a write run. Pure.
pub(super) fn raw_run_writes(cfg: &BenchConfig) -> bool {
    cfg.pts.is_some() || cfg.sprandom || cfg.verify.is_on() || cfg.tests.iter().any(|t| t.is_write_row() || t.is_sprandom())
}

/// Whether the run's end must treat the disk as unproven (keep it offline with its marker): leaked workers, or a Format that
/// may have reached the drive with its state not yet verified.
#[cfg(test)]
pub(crate) fn hold_workers_unproven(leaked: bool, format_unverified: bool) -> bool {
    leaked || format_unverified
}

/// Why the run's end keeps the disk offline (None: restore it): workers first, then a Format that may have reached the drive, then
/// a verified size change (the app brings that one back itself, after its own check).
#[cfg(any(windows, test))]
pub(crate) fn hold_reason(leaked: bool, format_unverified: bool, format_changed: bool) -> Option<super::offline::HoldReason> {
    use super::offline::HoldReason::*;
    // The format state always shows ("do not set this disk online"). A verified size change with workers that may still be writing is
    // not verified here: MapIO does not run its online check while a worker may write.
    if leaked && (format_unverified || format_changed) {
        Some(FormatWithWorkers)
    } else if format_unverified {
        Some(FormatUnverified)
    } else if leaked {
        Some(Workers)
    } else if format_changed {
        Some(FormatChanged)
    } else {
        None
    }
}

/// The one check after a sector-size change, used by the run and by the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`): the rescan IOCTL must succeed, the
/// Identify serial and sector size must read back, and Windows' own view must give the same serial and the wanted logical sector size.
#[cfg(windows)]
pub(crate) fn verify_formatted(disk_number: u32, windows_serial: &str, expect_identify_serial: &str, want_bytes: u32) -> Result<Vec<String>, String> {
    let mut log = crate::purge::rescan_and_verify(disk_number, expect_identify_serial, want_bytes)?;
    let info = sys::physical_info(disk_number)?;
    let same = crate::probe::serial_guard::normalize_serial(&info.serial) == crate::probe::serial_guard::normalize_serial(windows_serial);
    crate::purge::online_decision(want_bytes, same, Some(info.logical_sector_size))?;
    log.push(format!("Windows reports serial {} and {}-byte sectors for PhysicalDrive{disk_number}", info.serial, info.logical_sector_size));
    Ok(log)
}
#[cfg(not(windows))]
#[allow(dead_code)] // the non-Windows stub; its only caller is the Windows path
pub(crate) fn verify_formatted(_d: u32, _w: &str, _i: &str, _b: u32) -> Result<Vec<String>, String> {
    Err(crate::purge::NOT_BUILT_MSG.into())
}

/// The stop text when Windows did not report the new sector size: names the drive state and what was (not) read.
/// A Format is never sent to a disk the user had offline: MapIO did not take it offline, so it cannot be held and verified as its own.
pub(crate) fn purge_blocked_by_users_offline(guard_not_owned: bool) -> Option<String> {
    guard_not_owned.then(|| "Refused: the disk was already offline (not MapIO's hold); a secure erase is never sent to a disk the user offlined.".to_string())
}

/// The hold reason once it is known the command that may have reached the drive was a Sanitize.
#[cfg(any(windows, test))]
pub(crate) fn sanitize_reason(r: super::offline::HoldReason) -> super::offline::HoldReason {
    use super::offline::HoldReason::*;
    match r {
        FormatUnverified | FormatChanged => SanitizeUnverified,
        FormatWithWorkers => SanitizeWithWorkers,
        other => other,
    }
}

pub(crate) fn sector_wait_message(want: u32, seen: Option<u32>, last_err: &str) -> String {
    let windows = match seen {
        Some(n) => format!("Windows still reports {n}-byte sectors for it"),
        None => format!("Windows could not read the disk at all during the wait ({last_err})"),
    };
    format!("Drive state: the secure erase was sent and Identify read back {want}-byte sectors; this run keeps the disk offline, but after 30 s {windows}. Do not restart Windows or set the disk online: run the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`) (MapIO's check) before testing; nothing further was sent and the run stops here.")
}

/// SPRandom bounds that need the raw range's size: the run-level setting and every SPRandom step, with the rules of a file
/// target (`offsets::sprandom_refusal`) on the range `raw_usable_size` gives. Pure: runs before the lock and any write.
pub(super) fn raw_sprandom_refusal(cfg: &BenchConfig, disk_size: u64, sector: u32) -> Option<String> {
    if !(cfg.sprandom || cfg.tests.iter().any(|t| t.is_sprandom())) {
        return None;
    }
    let sz = match raw_usable_size(disk_size, test_bytes(cfg.size_mb), sector, RAW_EDGE_RESERVE) {
        Ok(sz) => sz,
        Err(e) => return Some(e),
    };
    if cfg.sprandom {
        if let Some(e) = super::offsets::sprandom_refusal(sz, cfg.spr_op.unwrap_or(0.15), cfg.spr_num_regions.unwrap_or(100), cfg.spr_cache_mb.unwrap_or(0), sys::available_physical_memory()) {
            return Some(format!("Refused: the run-level SPRandom setting: {e}."));
        }
    }
    for t in cfg.tests.iter().filter(|t| t.is_sprandom()) {
        if let Some(e) = super::offsets::sprandom_refusal(sz, t.spr_op.unwrap_or(0.15), t.spr_num_regions.unwrap_or(100), t.spr_cache_mb.unwrap_or(0), sys::available_physical_memory()) {
            return Some(format!("Refused: {}: {e}.", t.name));
        }
    }
    None
}

/// Refusals for a recording, decided before any I/O. A recording holds MapIO's own requests from a run on a test
/// file it prepared: not an existing file (the writes would be the user's), not a raw disk (its offsets are raw), and
/// the destination is a new name inside the trace folder (`trace_path::resolve_new`): never the replay trace, never an
/// existing file. Both trace names are checked as strings before anything touches the file system. Returns the resolved
/// destination.
pub(super) fn check_record(spec: &TestSpec, physical: bool, existing: bool, test_path: Option<&Path>, trace_dir: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let Some(dest) = spec.record_trace.as_deref() else { return Ok(None) };
    let name = &spec.name;
    if let Some(p) = super::trace_path::trace_name_problem(dest) {
        return Err(format!("Refused: {name}: recording \"{}\": {p}.", dest.escape_debug()));
    }
    if let Some(r) = spec.replay_trace.as_deref() {
        if let Some(p) = super::trace_path::trace_name_problem(r) {
            return Err(format!("Refused: {name}: replay trace \"{}\": {p}.", r.escape_debug()));
        }
    }
    if physical {
        return Err(format!("Refused: {name}: a recording is for test files only, never a raw disk."));
    }
    if spec.size_mix.is_some() || spec.trim_mix_pct.unwrap_or(0) > 0 {
        return Err(format!("Refused: {name}: a recording writes one request size and no TRIMs; a row with a size mix or TRIM in the mix cannot be recorded."));
    }
    if existing {
        return Err(format!("Refused: {name}: a recording needs a test file MapIO prepared; it cannot record a run on an existing file."));
    }
    if spec.threads.max(1) != 1 {
        return Err(format!("Refused: {name}: a recording needs one thread: with more, the stamps and the records are not in time order. Set threads to 1."));
    }
    if test_path.is_some_and(|t| t.to_string_lossy().chars().any(char::is_whitespace)) {
        return Err(format!("Refused: {name}: the test file's path has whitespace, which fio's iolog format cannot name; use a folder path without spaces."));
    }
    if spec.replay_trace.as_deref().is_some_and(|r| same_name(dest, r)) {
        return Err(format!("Refused: {name}: the recording \"{dest}\" is the replay trace it would overwrite; choose another name."));
    }
    let full = super::trace_path::resolve_new(trace_dir, dest).map_err(|e| format!("Refused: {name}: recording: {e}."))?;
    if test_path.and_then(|t| std::fs::canonicalize(t).ok()).is_some_and(|t| t == full) {
        return Err(format!("Refused: {name}: the recording \"{dest}\" is the test file itself; choose another name."));
    }
    Ok(Some(full))
}

/// True when two accepted trace names name the same file: either slash, and without case on Windows.
fn same_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.replace('\\', "/");
        if cfg!(windows) { s.to_ascii_lowercase() } else { s }
    };
    norm(a) == norm(b)
}

/// Creates a recording's file: fails when the destination exists (a link included), so nothing is ever overwritten.
/// `dest` is a path `check_record` resolved inside the trace folder.
pub(super) fn create_recording(dest: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().write(true).create_new(true).open(dest)
}

/// How long a replay row may run, in seconds: a replay has no time limit of its own, only a cap the user set stops it
/// (`Some`). Its timeline has no length limit (`timeline`).
pub(super) fn replay_cap(user_cap: Option<u64>) -> Option<u64> {
    user_cap.map(|c| c.max(1))
}

/// The name of one pass's series file: start time, a process-wide counter and the row name made safe, so a warm-up, a
/// retest or a second pass of the same row never collide (the file is created new, never overwritten).
pub(super) fn series_file_name(row: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let safe: String = row.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(48).collect();
    format!("{}-{}-{safe}.bins.jsonl", now_ms(), N.fetch_add(1, Ordering::Relaxed))
}

/// The CPU value of bin `bin` from the queued runs (each `(end, value)` covers the bins before `end`); drained runs go.
fn cpu_of(q: &mut std::collections::VecDeque<(usize, Option<f32>)>, bin: usize) -> Option<f32> {
    while q.front().is_some_and(|(end, _)| *end <= bin) {
        q.pop_front();
    }
    q.front().and_then(|(_, v)| *v)
}

/// Moves the next whole second's latency from the live bins to the kept rows and the series file.
fn drain_sec(bins: &Bins, dr: &mut super::timeline::Drained) {
    let mut h = vec![0u64; SEC_BUCKETS];
    let ns = bins.sec_into(dr.secs_in, &mut h);
    if dr.split_rw {
        let mut hr = vec![0u64; SEC_BUCKETS];
        let nsr = bins.sec_into_r(dr.secs_in, &mut hr);
        dr.push_sec_rw(&h, ns, Some((&hr, nsr)));
    } else {
        dr.push_sec(&h, ns);
    }
}

/// Reads and checks a replay trace for one row before any I/O: test files only, one thread, the row's block size equal
/// to the trace's request size, and no pacing or pattern knob that would fight the trace's own offsets and timing.
pub(super) fn load_replay(spec: &TestSpec, physical: bool, existing: bool, file_size: u64, trace_dir: Option<&Path>) -> Result<(super::trace::ReplayPlan, PathBuf), String> {
    let name = &spec.name;
    let Some(trace_name) = spec.replay_trace.as_deref() else { return Err(format!("{name}: no replay trace is named.")) };
    // The name is checked as a string first: a refused name never reaches the file system.
    if let Some(p) = super::trace_path::trace_name_problem(trace_name) {
        return Err(format!("Refused: {name}: replay trace \"{}\": {p}.", trace_name.escape_debug()));
    }
    if physical {
        return Err(format!("Refused: {name}: a replay runs on a test file only, never a raw disk."));
    }
    if spec.threads.max(1) != 1 {
        return Err(format!("Refused: {name}: a replay runs on one thread (the trace is one ordered stream); set threads to 1."));
    }
    if spec.size_mix.is_some() || spec.burst.is_some() || spec.burst_delay_us.is_some() || spec.trim_mix_pct.unwrap_or(0) > 0 || spec.refill_pct.unwrap_or(0) > 0 || spec.arrival.is_some() {
        return Err(format!("Refused: {name}: a replay takes its sizes, offsets and timing from the trace; remove the size mix, burst, TRIM in the mix, refill or arrival knob."));
    }
    if spec.rate_iops.is_some() || spec.rate_mbps.is_some() || spec.think_us.is_some() || spec.split_bytes || spec.dist.is_some() || spec.no_repeat {
        return Err(format!("Refused: {name}: a replay takes its offsets and timing from the trace; remove the rate cap, think time, split, distribution or no-repeat knob."));
    }
    if spec.ramp.unwrap_or(0) > 0 {
        return Err(format!("Refused: {name}: a replay has no ramp; a ramp would spend the head of the trace before measuring starts. Set ramp to 0."));
    }
    let scale = spec.replay_scale.unwrap_or(1.0);
    if !(scale.is_finite() && scale > 0.0) {
        return Err(format!("Refused: {name}: replay speed {scale} must be a finite number above 0."));
    }
    let path = super::trace_path::resolve_existing(trace_dir, trace_name).map_err(|e| format!("Refused: {name}: {e}."))?;
    // One streaming pass over the file: nothing per op is kept, so a trace of any size is checked with flat memory.
    let f = super::trace::open_trace_file(&path).map_err(|e| format!("Refused: {name}: trace \"{trace_name}\": {e}."))?;
    let mut stream = super::trace::TraceStream::open(std::io::BufReader::with_capacity(64 << 10, f)).map_err(|e| format!("Refused: {name}: {e}"))?;
    let idle_cap_ns = spec.replay_idle_cap_ms.map(|ms| ms.saturating_mul(1_000_000));
    let mut sched = super::trace::Schedule::new(stream.timed, scale, idle_cap_ns);
    let scan = super::trace::scan_replay(&mut stream, file_size, ALIGN as u64, &mut sched).map_err(|e| if e.starts_with("Refused") { format!("{name}: {e}") } else { format!("Refused: {name}: {e}") })?;
    let bs = scan.bs;
    if bs != spec.bs {
        return Err(format!("Refused: {name}: the row's block size is {} B but the trace's requests are {bs} B; set the row to {bs} B.", spec.bs));
    }
    // The trace's directions decide the row's read share, and the handle's access comes from that share (the worker
    // takes each request's direction from the trace). A mismatch is refused here, not as a failed request mid-run.
    let (reads, writes) = (scan.reads, scan.writes);
    let mixed = reads > 0 && writes > 0;
    let (share_ok, need) = if mixed {
        ((1..=99).contains(&spec.read_pct), "between 1% and 99%")
    } else if writes == 0 {
        (spec.read_pct == 100, "100%")
    } else {
        (spec.read_pct == 0, "0%")
    };
    if !share_ok {
        return Err(format!("Refused: {name}: the trace has {reads} reads and {writes} writes, so the row's read share must be {need} (it is {}%).", spec.read_pct));
    }
    if writes > 0 && existing {
        return Err(format!("Refused: {name}: the trace has {writes} writes and cannot replay onto an existing file; a replay onto an existing file is read-only."));
    }
    Ok((super::trace::ReplayPlan { scan, scale, idle_cap_ns, file_size, align: ALIGN as u64 }, path))
}

/// The first refused replay row of a run, checked at run start before any row runs or any file is touched, so a bad
/// replay row refuses the whole run rather than running the rows before it. `size` is the test file size the run uses.
pub(super) fn replay_refusal_at_start(tests: &[TestSpec], physical: bool, existing: bool, size: u64, trace_dir: Option<&Path>) -> Option<String> {
    tests.iter().filter(|t| t.replay_trace.is_some()).find_map(|t| load_replay(t, physical, existing, size, trace_dir).err())
}

/// Why a block-size mix, a burst or a burst delay cannot run on this row, or None. Lines are multiples of 4 KiB, the
/// row's block size is the largest line, and the shares add up to 100. A size mix runs on every loop (fio `bssplit`):
/// the blocking QD1 path and the queued loops, where each line's size must appear once (a completion names its line by
/// its length). Bursts run on the blocking QD1 path only. A size mix has no MB/s cap (the cap counts bytes; the rate
/// applies to requests).
pub(super) fn size_mix_refusal(spec: &TestSpec, sync_q1: bool) -> Option<String> {
    let sync = use_sync(sync_q1, spec.qd.max(1) as usize);
    if let Some(lines) = &spec.size_mix {
        if lines.is_empty() || lines.len() > 16 {
            return Some("a size mix takes 1 to 16 lines".into());
        }
        // A whole number of 512-byte sectors (the engine's floor). A drive whose logical sector is larger refuses its
        // smaller lines at the run's start (raw target check, and the PTS CBW check).
        if lines.iter().any(|l| l.bs == 0 || l.bs % 512 != 0) {
            return Some("each size in a mix must be a whole number of 512-byte sectors".into());
        }
        if lines.iter().any(|l| l.pct == 0) {
            return Some("each size line needs a share above 0%; remove the line".into());
        }
        let total: u64 = lines.iter().map(|l| u64::from(l.pct)).sum();
        if total != 100 {
            return Some(format!("the size shares add up to {total}%, not 100%"));
        }
        let max = lines.iter().map(|l| l.bs).max().unwrap_or(0);
        if spec.bs != max {
            return Some(format!("the row's block size ({} bytes) must be the largest size in the mix ({max} bytes)", spec.bs));
        }
        if spec.seq {
            return Some("a size mix on a sequential row would skip space: the cursor steps by the largest size".into());
        }
        if spec.rate_mbps.is_some() {
            return Some("a size mix with a MB/s cap is not built; use Rate IOPS".into());
        }
        if !sync {
            let mut sizes: Vec<u64> = lines.iter().map(|l| l.bs).collect();
            sizes.sort_unstable();
            if sizes.windows(2).any(|w| w[0] == w[1]) {
                return Some("each size may appear once in a mix at queue depth above 1 (or with the blocking switch off); merge the shares of the repeated size".into());
            }
        }
    }
    if spec.burst.is_some() || spec.burst_delay_us.is_some() {
        if !sync {
            return Some("burst and delay run on the blocking QD1 path only (queue depth 1 with the blocking switch on)".into());
        }
        // A rate cap sets each request's intended time at its pacer slot, so the burst wait would count as lateness (the
        // host held the request). Think time is refused for the same reason. Burst rows are unpaced, as the contract says.
        if spec.rate_iops.is_some() || spec.rate_mbps.is_some() || spec.think_us.unwrap_or(0) > 0 {
            return Some("a burst on a paced row (Rate IOPS, Rate MB/s or think time) would count the burst wait in intended-time latency (TIMING-CONTRACT, Latency); use an unpaced row".into());
        }
        if spec.burst.unwrap_or(0) == 0 {
            return Some("a burst delay needs a burst length above 0".into());
        }
        if spec.burst_delay_us.unwrap_or(0) == 0 {
            return Some("a burst length needs a delay above 0 us; without one it does nothing".into());
        }
    }
    None
}

/// Unbuffered I/O (Windows NO_BUFFERING, Linux O_DIRECT) must be aligned to the volume's logical sector. For a file target
/// whose sector size was read (`logical_sector`, from the manifest), names the first row whose block size, alignment or
/// size-mix line is not a whole number of sectors, so a 512 B request on a 4096-byte-sector volume is refused before any
/// measured I/O. `None` sector (not read) refuses nothing; buffered runs have no sector rule. Raw targets have their own
/// check (`run_synced`, against the disk's sector).
pub(super) fn unbuffered_file_sector_refusal(tests: &[TestSpec], logical_sector: Option<u64>, unbuffered: bool) -> Option<String> {
    let sector = logical_sector.filter(|s| *s > 512 && unbuffered)?;
    for t in tests.iter().filter(|t| !t.is_phase_step()) {
        if t.bs % sector != 0 {
            return Some(format!("Refused: {}: block size {} bytes is not a multiple of the volume's {sector}-byte logical sector, which unbuffered I/O needs. Turn unbuffered off, use a larger size, or test a volume with 512-byte sectors.", t.name, t.bs));
        }
        if let Some(a) = t.align.filter(|a| (*a).max(512) % sector != 0) {
            return Some(format!("Refused: {}: alignment {a} bytes is not a multiple of the volume's {sector}-byte logical sector, which unbuffered I/O needs.", t.name));
        }
        if let Some(st) = t.streams.iter().flatten().find(|st| st.bs % sector != 0) {
            return Some(format!("{}: stream is not aligned to the volume's {sector}-byte sector", st.name));
        }
        if let Some(l) = t.size_mix.iter().flatten().find(|l| l.bs % sector != 0) {
            return Some(format!("Refused: {}: size-mix line of {} bytes is not a multiple of the volume's {sector}-byte logical sector, which unbuffered I/O needs (a 512-byte line needs a 512-byte-sector volume).", t.name, l.bs));
        }
    }
    None
}

pub(super) fn validate_controls(spec: &TestSpec, o: &Opts) -> Result<(), String> {
    io_knobs_check(spec, &o.tuning, o.sync_q1, o.unbuffered, o.physical.is_some())?;
    check_knobs(spec, &o.tuning, o.sync_q1)?;
    if spec.trim_mix_pct.unwrap_or(0) > 0 {
        if o.existing {
            return Err(format!("Refused: {}: TRIM in the mix on an existing file: MapIO never writes to a file it did not create.", spec.name));
        }
        if o.physical.is_some() {
            return Err(format!("Refused: {}: TRIM in the mix on a raw device is not built; the raw write gates do not enable it.", spec.name));
        }
    }
    if let Some(why) = super::worker::refill_pattern_refusal(&o.pattern, spec.refill_pct) {
        return Err(format!("Refused: {}: {why}.", spec.name));
    }
    if let Some(e) = spec::passthrough_row_refusal(&o.tuning, spec, o.sync_q1, o.write_through) { return Err(e); }
    Ok(())
}

/// The preadv2 engine's RWF flags are checked on the open file before any request: a flag this kernel or file system
/// refuses refuses the row here, with the kernel's error (one 4 KiB read-only probe, data discarded). Other engines pass through.
fn preadv2_probe(f: std::fs::File, t: &super::spec::Tuning) -> std::io::Result<std::fs::File> {
    if let Some(bits) = super::io_knobs::rwf_flags(t) {
        sys::rwf_probe(&f, bits).map_err(|e| std::io::Error::new(e.kind(), format!("Refused: the kernel or file system refused RWF flags {bits:#x} on this file ({e})")))?;
    }
    Ok(f)
}

/// Every knob refusal for one row. The run calls it for every row before any target is opened (so a refused knob on any
/// row stops the whole run), and `run_test` calls it again for the row it runs.
#[cfg_attr(windows, allow(unused_variables))] // `tuning` is read only by the Linux-only DiskSpd refusal
/// The io knobs (engine, registration, poll, submit and reap) checked before any I/O: refused with the reason when the
/// row cannot run on this system (see `io_knobs`), and the IoRing engine refused on a raw device.
pub(super) fn io_knobs_check(spec: &TestSpec, tuning: &Tuning, sync_q1: bool, unbuffered: bool, physical: bool) -> Result<(), String> {
    if physical && tuning.engine == Engine::Ioring {
        return Err(format!("Refused: {}: the IoRing engine runs on test files only; a raw device uses the native engine (set Engine = native).", spec.name));
    }
    if physical && matches!(tuning.engine, Engine::Libaio | Engine::Preadv2) {
        return Err(format!("Refused: {}: the {} engine runs on test files only; a raw device uses the native engine (set Engine = native).", spec.name, super::io_knobs::engine_name(tuning.engine)));
    }
    let os = if cfg!(windows) { IoOs::Windows } else { IoOs::Linux };
    let sync = use_sync(sync_q1, spec.qd.max(1) as usize);
    if let Some(why) = io_knobs_refusal(tuning, spec.qd, sync, unbuffered, os) {
        return Err(format!("Refused: {}: {why}", spec.name));
    }
    // What the kernel or OS can build is probed here, for every row, before any target opens (a probe builds a ring or a
    // context and drops it). A row that uses no ring is not probed.
    let needs_ring = !sync && (tuning.engine == Engine::Ioring || tuning.engine == Engine::Libaio || matches!(tuning.poll, PollMode::Iopoll | PollMode::Sqpoll));
    let caps = if needs_ring { sys::engine_caps(spec.qd) } else { Default::default() };
    match super::io_knobs::engine_refusal(tuning, spec.qd, sync, os, &caps) {
        Some(why) => Err(format!("Refused: {}: {why}", spec.name)),
        None => Ok(()),
    }
}

pub(super) fn check_knobs(spec: &TestSpec, tuning: &Tuning, sync_q1: bool) -> Result<(), String> {
    check_steady_metric(spec, tuning.stats)?;
    // DiskSpd's open mode is defined by its FILE_FLAG_RANDOM_ACCESS-off hint; the Linux open ignores hints, so the mode
    // would not be what DiskSpd runs. Refused here rather than run under the MapIO hint.
    #[cfg(not(windows))]
    if matches!(tuning.open, OpenMode::Diskspd) {
        return Err(format!("Refused: {}: the DiskSpd open mode cannot run on Linux (its open hint is a Windows flag and no Linux open applies it); use the MapIO open mode.", spec.name));
    }
    if spec.read_pct > 100 { return Err(format!("Refused: {}: read share {}% is above 100.", spec.name, spec.read_pct)); }
    if spec.read_pct == 100 && (spec.flush || spec.fsync_every.unwrap_or(0) > 0) {
        return Err(format!("Refused: {}: a flush or fsync on an all-read test does nothing; remove it or add writes.", spec.name));
    }
    // Dedupe and compress shape the bytes a write sends; an all-read row sends none, so they would do nothing.
    if spec.read_pct == 100 && spec.dedupe_pct.unwrap_or(0) > 0 {
        return Err(format!("Refused: {}: dedupe does nothing on an all-read row (no data is written); remove it or add writes.", spec.name));
    }
    if spec.read_pct == 100 && spec.compress_pct.unwrap_or(0) > 0 {
        return Err(format!("Refused: {}: compress does nothing on an all-read row (no data is written); remove it or add writes.", spec.name));
    }
    if let Some(p) = spec.trim_pct.filter(|p| *p > 100) {
        return Err(format!("Refused: {}: TRIM share {p}% is above 100.", spec.name));
    }
    // Arrival pattern of the rate cap: only "fixed" and "poisson" exist, and Poisson gaps need a rate to be drawn from.
    if let Some(a) = spec.arrival.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        match a.to_ascii_lowercase().as_str() {
            "fixed" => {}
            "poisson" if spec.rate_iops.is_none() && spec.rate_mbps.is_none() => {
                return Err(format!("Refused: {}: Poisson arrivals need a rate cap (Rate IOPS or Rate MB/s); with no cap there is no arrival pattern to randomize.", spec.name));
            }
            "poisson" => {}
            _ => return Err(format!("Refused: {}: arrival \"{a}\" is not fixed or poisson.", spec.name)),
        }
    }
    // Every TRIM (trim_pct and trim_mix_pct) needs the row's explicit opt-in: a TRIM is a command to the drive under the
    // test file. Refused here, before any file is prepared, because the pre-pass calls check_knobs for every row.
    if (spec.trim_pct.unwrap_or(0) > 0 || spec.trim_mix_pct.unwrap_or(0) > 0) && spec.trim_opt_in != Some(true) {
        return Err(format!("Refused: {}: TRIM needs the explicit TRIM opt-in (trim_opt_in on the row, or the profile's TRIM opt-in); no TRIM is sent without it.", spec.name));
    }
    // TRIM in the mix (trim_mix_pct): a blocking QD1 loop on a file with writes, as the trim is a synchronous call on the
    // slot's own thread. On a row that also reads, a read of a trimmed block returns what the OS gives for a deallocated
    // range; the row's trimmed-block map (`trim_map`) counts those reads and the result notes them. An all-read row
    // opens the file read-only, so it cannot trim.
    if let Some(p) = spec.trim_mix_pct.filter(|p| *p >= 100) {
        return Err(format!("Refused: {}: TRIM in the mix share {p}% would make every turn a trim: the row does no I/O.", spec.name));
    }
    if spec.trim_mix_pct.unwrap_or(0) > 0 {
        if spec.read_pct >= 100 {
            return Err(format!("Refused: {}: TRIM in the mix on an all-read row: the row opens the test file read-only, so it cannot trim; give the row a write share.", spec.name));
        }
        if spec.rate_iops.is_some() || spec.rate_mbps.is_some() || spec.think_us.unwrap_or(0) > 0 || spec.burst.is_some() {
            return Err(format!("Refused: {}: TRIM in the mix on a paced, think-time or burst row would count host time in intended-time latency (TIMING-CONTRACT, Latency); use an unpaced row.", spec.name));
        }
        if !use_sync(sync_q1, spec.qd.max(1) as usize) {
            return Err(format!("Refused: {}: TRIM in the mix runs on the blocking QD1 path only (queue depth 1 with the blocking switch on); the other loops would stall their completions during each trim.", spec.name));
        }
    }
    if let Some(why) = size_mix_refusal(spec, sync_q1) {
        return Err(format!("Refused: {}: {why}.", spec.name));
    }
    // Fresh data per write (refill_pct). The pattern check is in `run_test` (it needs the write pattern).
    if let Some(p) = spec.refill_pct.filter(|p| *p > 100) {
        return Err(format!("Refused: {}: refill share {p}% is above 100.", spec.name));
    }
    if spec.refill_pct.unwrap_or(0) > 0 {
        if spec.read_pct == 100 {
            return Err(format!("Refused: {}: refill does nothing on an all-read row (no data is written); remove it or add writes.", spec.name));
        }
        if spec.rate_iops.is_some() || spec.rate_mbps.is_some() || spec.think_us.unwrap_or(0) > 0 || spec.burst.is_some() {
            return Err(format!("Refused: {}: refill on a paced, think-time or burst row would count host time in intended-time latency (TIMING-CONTRACT, Latency); use an unpaced row.", spec.name));
        }
        if spec.compress_pct.unwrap_or(0) > 0 {
            return Err(format!("Refused: {}: refill and compress both set the content of a write: compress fixes the buffer's compressibility at fill time and a refill would change it. Remove one.", spec.name));
        }
        if spec.dedupe_pct.unwrap_or(0) > 0 {
            return Err(format!("Refused: {}: refill and dedupe both set the content of a write: dedupe sends a shared source on some writes. Remove one.", spec.name));
        }
        if !use_sync(sync_q1, spec.qd.max(1) as usize) {
            return Err(format!("Refused: {}: refill runs on the blocking QD1 path only (queue depth 1 with the blocking switch on); the other loops would refill inside their completion handling. Set queue depth 1 or turn the blocking switch on.", spec.name));
        }
    }
    // A latency target used to flag the run after it ended, which is not a control. Refused before any I/O, so the knob
    // cannot be mistaken for a limit.
    if spec.latency_target_us.is_some() {
        return Err(format!("Refused: {}: a latency target is not a run control in MapIO (it only flagged the run after it ended). Clear it in the row's knobs (⚙, Clear), or set a rate cap or queue depth instead.", spec.name));
    }
    if spec.fsync_every.unwrap_or(0) > 0 && !use_sync(sync_q1, spec.qd.max(1) as usize) {
        return Err("Fsync N requires the blocking QD1 path".into());
    }
    // A distribution only picks random slots: sequential rows and no_repeat never call it (worker `pick`).
    if let Some(d) = spec.dist.as_deref().map(str::trim).filter(|d| !d.is_empty() && !d.eq_ignore_ascii_case("uniform")) {
        if let Err(e) = check_dist(d) {
            return Err(format!("Refused: {}: {e}.", spec.name));
        }
        if spec.seq {
            return Err(format!("Refused: {}: distribution {d} does nothing on a sequential row; remove it or make the row random.", spec.name));
        }
        if spec.no_repeat {
            return Err(format!("Refused: {}: distribution {d} does nothing with no_repeat (every slot is visited once); remove one of them.", spec.name));
        }
    }
    Ok(())
}

/// The stop request and worker lifetime are independent: a stopped worker may still be cleaning up.
pub(crate) fn benchmark_worker_active(stop: &std::sync::Arc<AtomicBool>) -> bool {
    std::sync::Arc::strong_count(stop) > 1
}

/// Waits up to `limit` for the worker that holds a clone of `stop` to end (its cleanup included). True when it ended.
/// The caller must not hold an extra clone itself. Used at app exit, so a stopped drive-profile or benchmark run can
/// delete its own file before the process goes away.
pub fn wait_for_worker_exit(stop: &std::sync::Arc<AtomicBool>, limit: std::time::Duration) -> bool {
    let t0 = std::time::Instant::now();
    while benchmark_worker_active(stop) {
        if t0.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    true
}

pub(super) fn quiet_sample_ok_with(pct: Option<f64>, g: &QuietGateCfg) -> bool { pct.is_some_and(|v| v.is_finite() && (0.0..g.cpu_max_pct).contains(&v)) }
pub(super) fn quiet_disk_delta(previous: (u64, u64), current: (u64, u64)) -> Option<(u64, u64)> {
    Some((current.0.checked_sub(previous.0)?, current.1.checked_sub(previous.1)?))
}
pub(super) fn quiet_disk_ok_with(delta_bytes: u64, delta_ops: u64, elapsed_s: f64, g: &QuietGateCfg) -> bool {
    if elapsed_s <= 0.0 { return false; }
    let mbps = (delta_bytes as f64 / 1e6) / elapsed_s;
    let iops = delta_ops as f64 / elapsed_s;
    mbps < g.disk_max_mbps && iops < g.disk_max_iops
}

/// A quiet-gate measurement that passed is `Quiet`; other programs' load is `NotQuiet` and a counter that could not be read
/// is `Unchecked` when the gate only warns; the user's stop is never a verdict. Pure, so the warn/refuse choice is tested without a machine.
#[derive(Debug, PartialEq)]
pub(super) enum QuietVerdict {
    Quiet(String),
    NotQuiet(String),
    Unchecked(String),
}

impl QuietVerdict {
    /// The one-line note the run record and the profile guard keep.
    pub(super) fn into_note(self) -> String {
        match self {
            QuietVerdict::Quiet(note) => note,
            QuietVerdict::NotQuiet(reason) => format!("not quiet, run continues (warned): {reason}"),
            QuietVerdict::Unchecked(reason) => format!("not checked, run continues (warned): {reason}"),
        }
    }
}

pub(super) fn quiet_outcome(measured: Result<String, String>, g: &QuietGateCfg) -> Result<QuietVerdict, String> {
    match measured {
        Ok(note) => Ok(QuietVerdict::Quiet(note)),
        Err(e) if e == "stopped" => Err(e),
        Err(e) if g.refuse => Err(e),
        Err(e) if e.starts_with("CPU quiet gate unavailable") || e.starts_with("Disk quiet gate unavailable") => Ok(QuietVerdict::Unchecked(e)),
        Err(e) => Ok(QuietVerdict::NotQuiet(e)),
    }
}
/// The CPU quiet gate's windows: this many samples, each this long, so the gate looks at about 2.5 s of the machine.
pub(super) const QUIET_CPU_SAMPLES: usize = 5;
pub(super) const QUIET_CPU_WINDOW_MS: u64 = 500;

/// The CPU quiet gate's verdict on the other programs' CPU: the median of the sample windows (MapIO's own process already
/// taken out) must be under 10%. One busy window does not refuse; a sustained load does. Returns the median on a pass.
pub(super) fn quiet_cpu_verdict_with(samples: &[Option<f64>], g: &QuietGateCfg) -> Result<f64, String> {
    let mut busy = Vec::with_capacity(samples.len());
    for s in samples {
        match s {
            Some(v) => busy.push(*v),
            None => return Err("CPU quiet gate unavailable: the CPU counters did not advance over a sample window; quiet not verified.".into()),
        }
    }
    let m = crate::stats::median(&busy).ok_or("CPU quiet gate unavailable: no CPU samples; quiet not verified.")?;
    if quiet_sample_ok_with(Some(m), g) {
        Ok(m)
    } else {
        Err(format!(
            "CPU quiet gate failed (median {m:.1}% busy of {} windows of {} ms, MapIO's own process excluded; requires <{:.1}%). Wait for background work to finish and retry.",
            busy.len(),
            QUIET_CPU_WINDOW_MS,
            g.cpu_max_pct
        ))
    }
}

/// The run's status for a quiet-gate refusal: `refused: <reason>` (the CLI exits with `CLI_EXIT_REFUSED`).
pub(super) fn quiet_refusal_status(reason: &str) -> String {
    format!("refused: {reason}")
}

/// The CLI exit code for a finished run: 0 completed, 3 refused before any test (a `refused: ` status), 1 any other
/// end or a disk left offline. Refusals are never 0.
pub fn cli_exit_code(status: &str, left_offline: bool) -> i32 {
    if left_offline {
        1
    } else if status == "completed" {
        0
    } else if status.starts_with("refused: ") {
        3
    } else {
        1
    }
}

/// The quiet gate for one target under `g`: a warning or a refusal per `g.refuse` (see `quiet_outcome`).
pub(super) fn quiet_gate_run(drive: &str, physical_disk: Option<u32>, stop: &AtomicBool, g: &QuietGateCfg) -> Result<QuietVerdict, String> {
    quiet_outcome(quiet_cpu_gate_measure(drive, physical_disk, stop, g), g)
}

/// The quiet gate for the drive-profile guard, which has no thresholds of its own yet: the defaults, warn on failure.
pub(super) fn quiet_cpu_gate(drive: &str, physical_disk: Option<u32>, stop: &AtomicBool) -> Result<String, String> {
    quiet_gate_run(drive, physical_disk, stop, &QuietGateCfg::default()).map(QuietVerdict::into_note)
}

/// Samples the machine under `g`'s limits: the first failing sample stops the sampling with its reason (`Err`).
fn quiet_cpu_gate_measure(drive: &str, physical_disk: Option<u32>, stop: &AtomicBool, g: &QuietGateCfg) -> Result<String, String> {
    let mut previous = sys::system_times().ok_or("CPU quiet gate unavailable; quiet not verified")?;
    let mut own_previous = sys::own_process_times().ok_or("CPU quiet gate unavailable; quiet not verified")?;
    let mut prev_disk = sys::disk_io_counters(drive, physical_disk);
    let mut samples: Vec<Option<f64>> = Vec::new();
    let mut disk_peak_mbps: Option<f64> = None;
    let mut disk_samples_complete = prev_disk.is_some();
    for _ in 0..QUIET_CPU_SAMPLES {
        let t0 = Instant::now();
        let window = Duration::from_millis(QUIET_CPU_WINDOW_MS);
        while t0.elapsed() < window {
            if stop.load(Ordering::Relaxed) { return Err("stopped".into()); }
            std::thread::sleep(Duration::from_millis(50).min(window.saturating_sub(t0.elapsed())));
        }
        let elapsed_s = t0.elapsed().as_secs_f64().max(0.1);
        let now = sys::system_times().ok_or("CPU quiet gate unavailable; quiet not verified")?;
        let own_now = sys::own_process_times().ok_or("CPU quiet gate unavailable; quiet not verified")?;
        samples.push(busy_pct_others(previous, now, own_previous, own_now));
        previous = now;
        own_previous = own_now;
        let current_disk = sys::disk_io_counters(drive, physical_disk);
        if let Some((db, do_)) = prev_disk.zip(current_disk).and_then(|(a, b)| quiet_disk_delta(a, b)) {
            let mbps = (db as f64 / 1e6) / elapsed_s;
            disk_peak_mbps = Some(disk_peak_mbps.map_or(mbps, |m| m.max(mbps)));
            if !quiet_disk_ok_with(db, do_, elapsed_s, g) {
                return Err(format!(
                    "Disk quiet gate failed ({mbps:.1} MB/s, {:.0} IOPS background I/O; requires <{:.1} MB/s and <{:.0} IOPS).",
                    do_ as f64 / elapsed_s,
                    g.disk_max_mbps,
                    g.disk_max_iops
                ));
            }
        } else {
            disk_samples_complete = false;
        }
        prev_disk = current_disk;
    }
    quiet_measured(&samples, disk_peak_mbps.filter(|_| disk_samples_complete), g)
}

/// The gate's answer once every window is sampled. `disk_peak_mbps` is None when the drive's I/O counters could not be read
/// in every window: then nothing shows that the drive was idle, so the gate does not pass. Pure.
pub(super) fn quiet_measured(samples: &[Option<f64>], disk_peak_mbps: Option<f64>, g: &QuietGateCfg) -> Result<String, String> {
    let median_busy = quiet_cpu_verdict_with(samples, g)?;
    let shown: Vec<f64> = samples.iter().flatten().map(|v| (v * 10.0).round() / 10.0).collect();
    let cpu = format!("CPU median {median_busy:.1}% of {} windows {shown:?}% (<{:.1}%, MapIO's own process excluded)", samples.len(), g.cpu_max_pct);
    match disk_peak_mbps {
        Some(m) => Ok(format!("passed: {cpu}; disk peak {m:.2} MB/s (<{:.1} MB/s)", g.disk_max_mbps)),
        None => Err(format!("Disk quiet gate unavailable: the drive's I/O counters could not be read, so background I/O on it is not verified. {cpu}.")),
    }
}

/// The run's test folder and file. Removed on every exit path, including a panic (Drop). The file is deleted by name
/// inside a folder MapIO holds open and checked is a real folder; deleting a link there removes only the link.
pub(super) struct TestFolder {
    pub(super) dir: PathBuf,
    pub(super) file: PathBuf,
    pub(super) guard: Option<sys::DirGuard>,
}
/// Bytes in each file of a multi-file row: the test size split `count` ways, rounded down to whole 4 KiB units and
/// whole blocks (so every request lands inside one file).
pub(super) fn multi_file_bytes(size: u64, count: u32, bs: u64) -> u64 {
    let unit = bs.max(4096);
    let unit = if unit.is_multiple_of(4096) { unit } else { unit * 4096 / gcd(unit, 4096) };
    (size / u64::from(count.max(1))) / unit * unit
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Whether no row of a created-file run touches the run's own test file: every planned row (sweep, recovery and phase
/// rows included) is an I/O row with `file_count` above 1, and nothing run-wide works on that file (PTS, SPRandom, data
/// verification, a sweep). Such a run creates the file without filling it (`create_unfilled`). Pure.
pub(super) fn run_file_unused(cfg: &BenchConfig) -> bool {
    let rows = pre_run_rows(cfg);
    !rows.is_empty()
        && cfg.pts.is_none()
        && cfg.sweep.is_none()
        && !cfg.sprandom
        && !cfg.verify.is_on()
        && rows.iter().all(|t| t.is_workload() && t.file_count.is_some_and(|n| n > 1))
}

/// Name of file `k` of a multi-file row, next to the run's test file in its private folder.
pub(super) fn multi_file_name(k: u32) -> String {
    format!("mapio-bench-mf{k}.tmp")
}

/// The files of one multi-file row (`file_count` above 1): created new and filled before the row, worker i on file
/// i mod count, removed when the row's pass ends (and by the folder cleanup if anything was left).
pub(super) struct MultiFiles {
    pub files: Vec<(PathBuf, sys::FileIdent)>,
    pub each: u64,
}

impl MultiFiles {
    #[allow(clippy::too_many_arguments)]
    fn prepare(path: &Path, size: u64, count: u32, spec: &TestSpec, o: &Opts, run_seed: u64, stop: &AtomicBool, traffic: &std::sync::Mutex<Traffic>) -> Result<MultiFiles, String> {
        let dir = path.parent().ok_or_else(|| format!("{}: the test folder is unknown.", spec.name))?;
        let each = multi_file_bytes(size, count, spec.bs);
        mark_files(dir, "multi", count).map_err(|e| format!("record multi-file ownership: {e}"))?;
        let mut out = MultiFiles { files: Vec::new(), each };
        out.files.try_reserve_exact(count as usize).map_err(|e| e.to_string())?;
        for k in 0..count {
            let p = dir.join(multi_file_name(k));
            let id = prepare_verified(&p, each, o, mix_seed(run_seed, u64::from(k), 7), stop, traffic, &|_| {}, None).map_err(|e| format!("{}: file {} of {count}: {e}", spec.name, k + 1))?;
            out.files.push((p, id));
        }
        Ok(out)
    }

    fn of(&self, tid: u32) -> &(PathBuf, sys::FileIdent) {
        &self.files[tid as usize % self.files.len()]
    }
}

impl Drop for MultiFiles {
    fn drop(&mut self) {
        for (p, _) in &self.files {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl TestFolder {
    pub(super) fn cleanup(&mut self) {
        if self.guard.is_some() {
            let _ = std::fs::remove_file(&self.file);
            // Keep the marker if any files need another cleanup attempt after a crash.
            let owner = self.guard.as_ref().and_then(|g| owned_files(&self.dir, g));
            if owner.is_some() {
                let removed = std::fs::read_dir(&self.dir).and_then(|mut entries| entries.try_for_each(|entry| {
                    let e = entry?;
                    if e.file_name() != OWNERSHIP && owned_name(&e.file_name().to_string_lossy(), &owner) {
                        std::fs::remove_file(e.path())?;
                    }
                    Ok::<_, std::io::Error>(())
                }));
                if removed.is_ok() { let _ = std::fs::remove_file(self.dir.join(OWNERSHIP)); }
            }
            // Fullness-sweep ballast lives in this held folder; `remove_dir` below would otherwise fail on it and leave it on the volume.
            super::filler::remove_ballast(&self.dir);
        }
        sys::release_keep_alive();
        // Release the folder before removing it (our own handle does not share delete).
        self.guard = None;
        let _ = std::fs::remove_dir(&self.dir);
    }
}
impl Drop for TestFolder {
    fn drop(&mut self) {
        self.cleanup();
    }
}

// Test-only, per thread: lets a test run `run()` past the CPU/disk quiet check, which other tests running at the same
// time would otherwise fail. Never compiled into the app; the manifest of such a run says the check was skipped.
#[cfg(test)]
thread_local! {
    pub(super) static SKIP_QUIET_GATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Median, slowest and fastest of two or more pass speeds, and whether they are more than 5% apart:
/// (fastest - slowest) / fastest > 0.05. None for fewer than two passes.
pub(super) struct Spread {
    pub(super) median: f64,
    pub(super) min: f64,
    pub(super) max: f64,
    pub(super) apart: bool,
}
pub(super) fn spread(v: &[f64]) -> Option<Spread> {
    if v.len() < 2 {
        return None;
    }
    let median = crate::stats::median(v)?;
    let (min, max) = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &x| (lo.min(x), hi.max(x)));
    Some(Spread { median, min, max, apart: max > 0.0 && (max - min) / max > 0.05 })
}

/// Folds the passes of one test into its result: the fastest measured pass (the first one on a tie) is the
/// measurement, every measured pass's speed and stall figure is kept, and traffic is the sum of every pass's
/// successful I/O, the discarded warm-up included.
///
/// Every pass (warm-up if any, plus every measured pass) is kept whole in `pass_detail` (every point of its series), along with `start_ms`/`end_ms`, `workers` and `sys_cpu_pct`.
///
/// With two or more measured passes the result also carries their median, slowest and fastest speed and the flag
/// `passes_over_5pct_apart`; `mbps` and the latency figures stay those of the fastest pass (CrystalDiskMark's rule).
/// The result's flags are the union of every measured pass's flags (not the warm-up's). Flags never trigger a
/// retest. Tolerated failures (`errors_tolerated`, `failed_requests`) are summed over the warm-up and every measured pass,
/// so the row reports every failure it tolerated, not only the fastest pass's.
pub(super) fn combine_passes(warm: Option<TestResult>, runs: Vec<TestResult>) -> Option<TestResult> {
    let passes = runs.len() as u32;
    let all: Vec<f64> = runs.iter().map(|r| r.mbps).collect();
    let slowest: Vec<Option<f64>> = runs.iter().map(|r| r.slowest_pct).collect();
    let measured_flags: Vec<String> = runs.iter().flat_map(|r| r.flags.iter().cloned()).collect();
    let mut detail: Vec<PassDetail> = Vec::with_capacity(warm.is_some() as usize + runs.len());
    detail.extend(warm.iter().map(|w| PassDetail::of(w, true)));
    detail.extend(runs.iter().map(|r| PassDetail::of(r, false)));
    let mut traffic = Traffic::default();
    for r in warm.iter().chain(runs.iter()) {
        traffic.merge(Traffic { read: r.traffic_r, written: r.traffic_w, prepared: 0, ..Default::default() });
    }
    let start = warm.iter().chain(runs.iter()).filter_map(|r| r.start_ms).min();
    let end = warm.iter().chain(runs.iter()).filter_map(|r| r.end_ms).max();
    // Build list 16: latency pooled over every measured pass, beside the fastest pass's figures (never the warm-up's).
    let pooled = pool_passes(&runs);
    // Tolerated failures: the warm-up's and every measured pass's, summed (the error budget is per pass; see
    // `TestSpec::error_budget`). Every one is in the run's error log file; the row keeps the newest `RECENT_WINDOW` of
    // the passes' windows, in pass order, and names the file.
    let tolerated: u64 = warm.iter().chain(runs.iter()).map(|r| r.errors_tolerated).sum();
    let mut failed = std::collections::VecDeque::with_capacity(RECENT_WINDOW);
    for f in warm.iter().chain(runs.iter()).flat_map(|r| r.failed_requests.iter().cloned()) {
        push_recent(&mut failed, f);
    }
    let log_file = warm.iter().chain(runs.iter()).find_map(|r| r.error_log_file.clone());
    let mut best: Option<TestResult> = None;
    for r in runs {
        if best.as_ref().is_none_or(|b| r.mbps > b.mbps) {
            best = Some(r);
        }
    }
    let mut b = best?;
    // Validity flags: those of any measured pass (the warm-up's never count), plus the pass-spread rule.
    let mut flags: Vec<String> = measured_flags;
    b.errors_tolerated = tolerated;
    b.failed_requests = failed.into();
    b.error_log_file = log_file;
    if tolerated > 0 {
        flags.push(FLAG_ERRORS_TOLERATED.into());
    }
    if let Some(s) = spread(&all) {
        b.median_mbps = Some(s.median);
        b.min_mbps = Some(s.min);
        b.max_mbps = Some(s.max);
        if s.apart {
            flags.push(FLAG_PASSES_APART.into());
        }
    }
    b.pass_cv = crate::stats::cv(&all);
    if let Some((low, high, confidence)) = crate::stats::median_ci(&all, 0.95) {
        b.median_ci_low = Some(low);
        b.median_ci_high = Some(high);
        b.median_ci_confidence = Some(confidence);
    }
    if b.ops_r + b.ops_w > 0 && b.median_mbps != Some(0.0) {
        flags.retain(|f| f != FLAG_NO_IO_COMPLETED);
    }
    flags.sort();
    flags.dedup();
    b.flags = flags;
    b.passes = passes;
    b.pass_mbps = all;
    b.pass_slowest_pct = slowest;
    b.pooled_lat = pooled;
    b.warmup_mbps = warm.as_ref().map(|w| w.mbps);
    b.pass_detail = detail;
    b.traffic_r = traffic.read;
    b.traffic_w = traffic.written;
    (b.start_ms, b.end_ms) = (start, end);
    b.worker_brief = b.workers.iter().map(WorkerBrief::of).collect();
    Some(b)
}

/// Change only throughput and its proportional IOPS headline. Latency and other details retain
/// the fastest measured pass and must be labeled accordingly by consumers.
pub(super) fn apply_headline_policy(result: &mut TestResult, policy: HeadlinePolicy) {
    result.headline_policy = policy;
    if policy == HeadlinePolicy::Median {
        if let Some(median) = result.median_mbps {
            if result.mbps > 0.0 { result.iops *= median / result.mbps; }
            result.mbps = median;
        }
    }
}

/// Folds measured external-tool passes into one `TestResult` with the same spread, CV,
/// confidence interval, flag union, and headline policy rules used for native passes.
pub(crate) fn combine_external_passes(
    mut passes: Vec<TestResult>,
    planned_passes: u32,
    policy: HeadlinePolicy,
) -> TestResult {
    let pass_mbps: Vec<f64> = passes.iter().map(|r| r.mbps).collect();
    let measured_flags: Vec<String> = passes.iter().flat_map(|r| r.flags.iter().cloned()).collect();
    let best = passes
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.mbps.total_cmp(&b.1.mbps))
        .map(|(n, _)| n)
        .unwrap_or(0);
    let observations = passes
        .iter_mut()
        .flat_map(|p| std::mem::take(&mut p.external_passes))
        .collect();
    let mut result = if passes.is_empty() {
        TestResult::default()
    } else {
        passes.swap_remove(best)
    };
    result.external_passes = observations;
    result.passes = planned_passes;
    result.pass_mbps = pass_mbps.clone();
    let mut flags = measured_flags;
    if let Some(s) = spread(&pass_mbps) {
        result.median_mbps = Some(s.median);
        result.min_mbps = Some(s.min);
        result.max_mbps = Some(s.max);
        if s.apart {
            flags.push(FLAG_PASSES_APART.into());
        }
    }
    result.pass_cv = crate::stats::cv(&pass_mbps);
    if let Some((low, high, confidence)) = crate::stats::median_ci(&pass_mbps, 0.95) {
        result.median_ci_low = Some(low);
        result.median_ci_high = Some(high);
        result.median_ci_confidence = Some(confidence);
    }
    if result.mbps > 0.0 && result.median_mbps != Some(0.0) {
        flags.retain(|f| f != FLAG_NO_IO_COMPLETED);
    }
    flags.sort();
    flags.dedup();
    result.flags = flags;
    apply_headline_policy(&mut result, policy);
    result
}

/// Runs one try of a test as `plan` lays it out. `one` measures a pass; `sleep` pauses (milliseconds) and is called
/// only for a non-zero gap, and must return early once a stop is asked for; `stopped` is checked before every pass
/// (warm-up included), so a stop during a gap starts no further pass. A stop returns the bare error "stopped".
///
/// The first error ends the try. With a warm-up or more than one pass, the message says which pass failed ("the
/// warm-up" or "pass N of M"). A stop after a measured pass retains the completed passes as a partial result.
/// On another error, completed passes remain in the run's traffic total.
pub(super) fn run_passes(plan: PassPlan, mut one: impl FnMut() -> Result<TestResult, String>, mut sleep: impl FnMut(u64), stopped: impl Fn() -> bool) -> Result<TestResult, String> {
    let total = plan.passes.max(1);
    let named = plan.warmup || total > 1;
    // `pass` is None for the warm-up, else the 1-based measured pass number.
    let mut step = |pass: Option<u32>, first: bool| -> Result<TestResult, String> {
        if !first && plan.pass_gap_ms > 0 {
            sleep(plan.pass_gap_ms);
        }
        if stopped() {
            return Err("stopped".into());
        }
        one().map_err(|e| {
            if e == "stopped" || !named {
                e
            } else {
                match pass {
                    None => format!("{e} (failed in the warm-up)"),
                    Some(k) => format!("{e} (failed in pass {k} of {total})"),
                }
            }
        })
    };
    let warm = if plan.warmup { Some(step(None, true)?) } else { None };
    let mut runs = Vec::with_capacity(total as usize);
    for k in 0..total {
        // A stop after a measured pass keeps the passes already measured (never thrown away); the result says so.
        if !runs.is_empty() && stopped() {
            break;
        }
        match step(Some(k + 1), k == 0 && warm.is_none()) {
            Ok(result) => runs.push(result),
            Err(error) if error == "stopped" && !runs.is_empty() => break,
            Err(error) => return Err(error),
        }
    }
    let early = (runs.len() as u32) < total;
    let mut r = combine_passes(warm, runs).ok_or_else(|| "no result".to_string())?;
    if early && !r.flags.iter().any(|f| f == FLAG_STOPPED_PARTIAL) {
        r.flags.push(FLAG_STOPPED_PARTIAL.into());
    }
    Ok(r)
}

/// Self-check: a test with a stall (slowest whole second under 70% of a pass's average) is measured again.
/// `any_pass` (set when a warm-up pass ran, the harness's CrystalDiskMark layout): a stall in any measured pass
/// counts; a stall in the discarded warm-up never does, as the warm-up is not a result. Without a warm-up (the app's
/// normal profiles) only the kept, best pass is checked, as before the warm-up change.
pub(super) fn needs_retest(spec: &TestSpec, r: &TestResult, any_pass: bool) -> bool {
    let stalled = if any_pass { r.pass_slowest_pct.iter().chain(std::iter::once(&r.slowest_pct)).any(|p| p.is_some_and(|v| v < 70.0)) } else { r.slowest_pct.is_some_and(|v| v < 70.0) };
    !spec.pre && spec.steady.is_none() && spec.delay_s.is_none() && !spec.split_bytes && stalled
}

/// One test: one try, and when `needs_retest` says so and no stop was asked for, exactly one more (never a third).
/// Every finished row goes to `row` as soon as it exists: on a retest the first try first, renamed "<name> (first
/// try)", then the retest with `retested` set, so the first try is kept even when the retest fails or is stopped.
/// Errors from `once` are passed back unchanged.
pub(super) fn try_with_retest(mut once: impl FnMut() -> Result<TestResult, String>, needs_retest: impl Fn(&TestResult) -> bool, stopped: impl Fn() -> bool, mut row: impl FnMut(TestResult)) -> Result<(), String> {
    let first = once()?;
    if !needs_retest(&first) || stopped() {
        row(first);
        return Ok(());
    }
    row(TestResult { name: format!("{} (first try)", first.name), ..first });
    let mut second = once()?;
    second.retested = true;
    row(second);
    Ok(())
}

/// RC-1: the row's thermal flags from its start and end snapshots (`drive_thermal::thermal_flags`); keeps the snapshots
/// that read anything.
pub(super) fn apply_thermal(r: &mut TestResult, start: crate::drive_thermal::ThermalSnapshot, end: crate::drive_thermal::ThermalSnapshot) {
    for f in crate::drive_thermal::thermal_flags(&start, &end) {
        if !r.flags.iter().any(|x| x == f) {
            r.flags.push(f.to_string());
        }
    }
    // The link ceiling (link_ceiling.rs): a rate the row's link cannot carry was served from a cache or RAM. One call here.
    if crate::link_ceiling::above_link_ceiling(start.link.as_deref(), end.link.as_deref(), r.bytes_r, r.bytes_w, r.secs) && !r.flags.iter().any(|x| x == crate::link_ceiling::FLAG_ABOVE_LINK_CEILING) {
        r.flags.push(crate::link_ceiling::FLAG_ABOVE_LINK_CEILING.to_string());
    }
    let keep = |s: crate::drive_thermal::ThermalSnapshot| (s != crate::drive_thermal::ThermalSnapshot::default()).then_some(s);
    r.thermal_start = keep(start);
    r.thermal_end = keep(end);
}

/// RC-1 window: the thermal start snapshot is taken before this pass of an attempt (0-based): the first
/// measured one, after any discarded warm-up.
pub(super) fn thermal_start_pass(warmup: bool) -> u64 {
    warmup as u64
}

/// One step of the RC-1 window for pass `k` (0-based within an attempt): before pass 0 the full snapshot (log,
/// thresholds, link); with a warm-up, before the first measured pass one log 02h read merged with it.
pub(super) fn thermal_window_step(k: u64, warmup: bool, cur: &mut Option<crate::drive_thermal::ThermalSnapshot>, full: impl FnOnce() -> crate::drive_thermal::ThermalSnapshot, log: impl FnOnce() -> crate::drive_thermal::ThermalSnapshot) {
    if k == 0 {
        *cur = Some(full());
    }
    if k > 0 && k == thermal_start_pass(warmup) {
        let f = cur.take().unwrap_or_default();
        *cur = Some(crate::drive_thermal::with_static(log(), &f));
    }
}

/// MapIO's version, from Cargo.toml.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What a run saves about its drive: model, reported product revision, bus, and the first 12 hex digits of the
/// SHA-256 of the serial number (tells two units of one model apart without saving the serial). "unavailable" for
/// anything the drive did not report or when the letter is on no single physical disk (RAM disk, spanned volume).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DriveRecord {
    pub(super) model: String,
    pub(super) revision: String,
    pub(super) bus: String,
    pub(super) serial_hash: String,
}

#[cfg(windows)]
pub(super) fn drive_record(id: Option<crate::disk_identity::DriveIdent>) -> DriveRecord {
    let or_un = |s: &str| if s.trim().is_empty() { "unavailable".to_string() } else { s.trim().to_string() };
    let id = id.unwrap_or_default();
    let serial_hash = super::offline::serial_hash(&id.serial);
    DriveRecord { model: or_un(&id.model), revision: or_un(&id.revision), bus: or_un(&id.bus), serial_hash }
}
/// The target the manifest collector reads a folder or file target by: on Windows the drive letter root (the collector finds
/// the disk by its letter), on Linux the path itself (its device number is read from it).
#[cfg(windows)]
pub(super) fn collector_target(drive: &str) -> String {
    drive_letter_root(drive)
}
#[cfg(not(windows))]
pub(super) fn collector_target(drive: &str) -> String {
    drive.to_string()
}
/// The drive letter root of a Windows target path (`G:\mapio-tests` -> `G:`); any other text is returned as it is.
#[cfg(windows)]
pub(super) fn drive_letter_root(target: &str) -> String {
    let b = target.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        target[..2].to_string()
    } else {
        target.to_string()
    }
}
/// The run record's drive identity from a sysfs read (Linux file runs). Same rules as `drive_record`: a gap is "unavailable".
#[cfg(target_os = "linux")]
pub(super) fn drive_record_sysfs(id: Option<crate::manifest::SysfsIdent>) -> DriveRecord {
    let or_un = |s: &str| if s.trim().is_empty() { "unavailable".to_string() } else { s.trim().to_string() };
    let id = id.unwrap_or_default();
    DriveRecord { model: or_un(&id.model), revision: or_un(&id.revision), bus: or_un(&id.bus), serial_hash: super::offline::serial_hash(&id.serial) }
}
#[cfg(not(windows))]
pub(super) fn drive_record_raw(model: &str, serial: &str) -> DriveRecord {
    let or_un = |s: &str| if s.trim().is_empty() { "unavailable".to_string() } else { s.trim().to_string() };
    let serial_hash = super::offline::serial_hash(serial);
    DriveRecord { model: or_un(model), revision: "unavailable".into(), bus: "unavailable".into(), serial_hash }
}

/// the path whose drive the telemetry folder must not share: the raw device, the existing file, or the drive
/// or folder under test.
/// The serial the Unix telemetry path is checked against: the configured one when there is one, else the drive's live serial.
/// The same rule as the run's gates, so an empty configured serial never reaches physical_dev_path. Pure.
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) fn telemetry_device_serial(configured: &str, live: &str) -> String {
    chosen_or_live_serial(configured, live)
}

fn telemetry_target(cfg: &BenchConfig, drive: &str, existing: Option<&std::path::Path>) -> PathBuf {
    match &cfg.target {
        #[cfg(windows)]
        Some(BenchTarget::Physical { disk_number, .. }) => PathBuf::from(format!(r"\\.\PhysicalDrive{disk_number}")),
        #[cfg(unix)]
        Some(BenchTarget::Physical { disk_number, serial }) => {
            let live = sys::physical_info(*disk_number).map(|i| i.serial).unwrap_or_default();
            sys::physical_dev_path(*disk_number, &telemetry_device_serial(serial, &live)).unwrap_or_default()
        }
        _ => existing.map(std::path::Path::to_path_buf).unwrap_or_else(|| PathBuf::from(drive)),
    }
}

pub(super) fn file_target_matches(selected: &str, explicit: &str) -> bool {
    if selected.starts_with('/') || explicit.starts_with('/') {
        fn normalize(s: &str) -> &str { if s == "/" { s } else { s.trim_end_matches('/') } }
        normalize(selected) == normalize(explicit)
    } else {
        selected.trim_end_matches('\\').eq_ignore_ascii_case(explicit.trim_end_matches('\\'))
    }
}

/// How the run's hold on a raw target ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // variants are built only on the Windows path
pub(super) enum HoldEnd {
    /// Nothing was held offline (file runs, reads, Linux, a disk that was offline already).
    NotHeld,
    /// Held to the end and brought back online.
    Restored,
    /// The disk was already online when the restore began (something put it online mid-run).
    Lost,
    /// The disk was no longer there at the end (unplugged).
    Gone,
    /// The disk with this serial was at another disk number at the end: not touched, it may still be offline.
    Moved,
    /// Could not be brought back online (the message says why); the disk is still offline.
    RestoreFailed(String),
    /// Linux: the exclusive hold was kept, not released, because a worker's I/O was not proven finished (the message says so).
    #[cfg(unix)]
    Kept(String),
}

/// The per-test flags and the run-level result of a hold's end. Returns the restore error (for the run's error text), if any.
/// `raw_target_held_offline` is claimed only when the disk was still offline at the end.
#[cfg(test)]
pub(super) fn apply_hold_end(results: &mut [TestResult], end: &HoldEnd) -> Option<String> {
    apply_hold_end_for(results, end, false, false)
}

/// `apply_hold_end`, knowing whether the disk is held after a Format that may have changed its sector size (then the flags and the
/// message never tell anyone to set it online).
pub(super) fn apply_hold_end_for(results: &mut [TestResult], end: &HoldEnd, format_hold: bool, sanitize: bool) -> Option<String> {
    let format_hold = format_hold && !sanitize;
    let flag = match end {
        HoldEnd::NotHeld => return None,
        HoldEnd::Restored => FLAG_RAW_TARGET_HELD_OFFLINE,
        HoldEnd::Lost | HoldEnd::Gone if sanitize => FLAG_RAW_TARGET_HOLD_LOST_SANITIZE,
        HoldEnd::Moved if sanitize => FLAG_RAW_TARGET_HOLD_MOVED_SANITIZE,
        HoldEnd::RestoreFailed(_) if sanitize => FLAG_DISK_LEFT_OFFLINE_SANITIZE,
        HoldEnd::Lost | HoldEnd::Gone if format_hold => FLAG_RAW_TARGET_HOLD_LOST_FORMAT,
        HoldEnd::Lost | HoldEnd::Gone => FLAG_RAW_TARGET_HOLD_LOST,
        HoldEnd::Moved if format_hold => FLAG_RAW_TARGET_HOLD_MOVED_FORMAT,
        HoldEnd::Moved => FLAG_RAW_TARGET_HOLD_MOVED,
        HoldEnd::RestoreFailed(_) if format_hold => FLAG_DISK_LEFT_OFFLINE_FORMAT,
        HoldEnd::RestoreFailed(_) => FLAG_DISK_LEFT_OFFLINE,
        #[cfg(unix)]
        HoldEnd::Kept(_) => FLAG_RAW_TARGET_HOLD_KEPT,
    };
    for r in results.iter_mut() {
        if !r.flags.iter().any(|f| f == flag) {
            r.flags.push(flag.into());
        }
    }
    match end {
        HoldEnd::RestoreFailed(e) => Some(e.clone()),
        HoldEnd::Moved if sanitize => Some(MOVED_MESSAGE_SANITIZE.to_string()),
        HoldEnd::Moved if format_hold => Some(MOVED_MESSAGE_FORMAT.to_string()),
        HoldEnd::Moved => Some(MOVED_MESSAGE.to_string()),
        #[cfg(unix)]
        HoldEnd::Kept(e) => Some(e.clone()),
        _ => None,
    }
}

/// The same after a Format that may have changed the sector size: never an instruction to set the disk online.
pub(super) const MOVED_MESSAGE_FORMAT: &str = "The raw target disk was found at a different disk number than where this run held it offline, so MapIO did not bring it back online. A secure erase may have changed its sector size and it was not verified: do not set it online; MapIO's check is required.";

/// The same after a Sanitize that may have run.
pub(super) const MOVED_MESSAGE_SANITIZE: &str = "The raw target disk was found at a different disk number than where this run held it offline, so MapIO did not bring it back online. A Sanitize may have run and the drive's state was not verified: do not set it online or restart Windows; run the Verify and bring online button in MapIO's Drives view (or `mapio-bench format-check`) (MapIO's check, including the Sanitize Status log).";

/// The run error for a disk found at another disk number: it was left alone and may still be offline.
pub(super) const MOVED_MESSAGE: &str = "The raw target disk was found at a different disk number than where this run held it offline, so MapIO did not bring it back online. It may still be offline: set it online in Disk Management or restart Windows (the offline is not persistent).";

/// The run's error text: its own error, then (if putting the raw target's disk back online failed) that, so the UI shows both.
pub(super) fn combine_run_error(error: Option<&str>, restore_failed: Option<&str>) -> Option<String> {
    match (error, restore_failed) {
        (Some(e), Some(r)) => Some(format!("{e} {r}")),
        (None, Some(r)) => Some(r.to_string()),
        (Some(e), None) => Some(e.to_string()),
        (None, None) => None,
    }
}

/// Watches the run's stop signal on its own thread until the run ends. Dropping it stops and joins that thread, so the
/// thread never outlives the run.
pub(super) struct StopWatch {
    done: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl StopWatch {
    pub(super) fn start(gate: control::Gate, stop: Arc<AtomicBool>) -> StopWatch {
        let done = Arc::new(AtomicBool::new(false));
        let d2 = done.clone();
        let handle = std::thread::spawn(move || {
            while !d2.load(Ordering::Relaxed) {
                if gate.stop_requested() {
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        StopWatch { done, handle: Some(handle) }
    }
}

impl Drop for StopWatch {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn run(cfg: BenchConfig, stop: Arc<AtomicBool>, emit: impl Fn(BenchEvent) + Send + Sync + 'static) {
    run_synced(cfg, stop, emit, None)
}

/// `run`, optionally held in step with the other runs of a multi-drive group at three kinds of points: after the quiet
/// checks (1), after the test file is prepared (2) and before each timed test (100 + its number).
/// Why the TRIM on a Windows drive is refused: a TRIM command goes to the drive under the test file, so a TRIM never runs on
/// the system drive. Returns None for any other drive (or for a path that names no drive letter).
pub(super) fn trim_drive_refusal(drive: &str, system_drive: &str) -> Option<String> {
    let letter = |s: &str| s.trim().chars().next().filter(|c| c.is_ascii_alphabetic()).map(|c| c.to_ascii_uppercase());
    match (letter(drive), letter(system_drive)) {
        (Some(d), Some(s)) if d == s => Some(format!("TRIM is refused on the system drive {d}: (TRIM sends a command to the drive under the test file); point the test at another drive")),
        _ => None,
    }
}

/// Whether any row of the run deallocates blocks of the test file (TRIM percent or TRIM in the mix). Such a run cannot
/// claim that the created file's contents are known valid, because the OS may have deallocated written blocks.
pub(super) fn trim_makes_contents_unknown(tests: &[TestSpec]) -> bool {
    tests.iter().any(|t| t.effective_trim_space_pct().unwrap_or(0) > 0 || t.effective_trim_io_pct().unwrap_or(0) > 0 || t.is_trim_step())
}

/// Every refusal of a run that needs no file and no device: the rows' own checks, the refill pattern and the TRIM drive
/// check. `run_synced` calls it before any file is prepared or any target is opened, so a refused row on any test stops
/// the whole run, not only the row that trips it.
/// The bytes a run's test file is sized to: `size_mb` MiB exactly as set. The app puts no floor or ceiling on it (a whole-drive
/// fill of a 2 TB drive is not cut to 1 TiB); a size that cannot be held is refused where it is used, not changed here.
pub(super) fn test_bytes(size_mb: u64) -> u64 {
    size_mb.saturating_mul(1 << 20)
}

pub(super) fn prepass_refusal(cfg: &BenchConfig, is_physical: bool, drive: &str) -> Option<String> {
    // A created test file needs a size: 0 MB would run a test over no bytes. An existing file is sized by its own length, and a
    // raw disk by its capacity.
    if matches!(cfg.target, None | Some(BenchTarget::File { .. })) && cfg.size_mb == 0 {
        return Some("Refused: size_mb is 0, so the test file would be empty; set the test size in MB (for example 16384).".into());
    }
    let rows = pre_run_rows(cfg);
    if matches!(cfg.sweep, Some(SweepPlan::Fullness { .. })) && (is_physical || matches!(cfg.target, Some(BenchTarget::ExistingFile { .. }))) {
        return Some("Refused: a fullness sweep fills the volume with ballast files in MapIO's own test folder; it does not run on a raw device or an existing file.".into());
    }
    // The run-level SPRandom setting gets the same bounds as a step (regions, cache), before any open or write. A raw target's
    // size is checked after its identity read (`raw_sprandom_refusal`), before its lock.
    if cfg.sprandom {
        let regions = cfg.spr_num_regions.unwrap_or(100);
        let cache_mb = cfg.spr_cache_mb.unwrap_or(0);
        let checked = if is_physical {
            super::offsets::spr_regions_refusal(regions)
        } else {
            super::offsets::sprandom_refusal(test_bytes(cfg.size_mb), cfg.spr_op.unwrap_or(0.15), regions, cache_mb, sys::available_physical_memory())
        };
        if let Some(e) = checked { return Some(format!("Refused: the run-level SPRandom setting: {e}.")); }
    }
    // The legacy run-level SPRandom and the per-row SPRandom steps would both precondition the file: one place only.
    if cfg.sprandom && rows.iter().any(|t| t.is_sprandom()) {
        return Some("Refused: the run-level SPRandom setting and a SPRandom step both precondition the file; keep the SPRandom step and turn the run-level setting off.".into());
    }
    // A sweep clones its base row for every step, so a phase step there would run once per sweep step.
    if cfg.sweep.is_some() && rows.iter().any(|t| t.is_phase_step()) {
        return Some("Refused: a sweep runs its base row once per step; a phase step (SPRandom, TRIM, idle) cannot be in a sweep. Remove the step or the sweep.".into());
    }
    if cfg!(windows) && !is_physical && rows.iter().any(|t| t.effective_trim_space_pct().unwrap_or(0) > 0 || t.effective_trim_io_pct().unwrap_or(0) > 0 || t.is_trim_step()) {
        // The system drive comes from GetWindowsDirectory, not from the SystemDrive environment variable a parent can set.
        let system = super::sysvol::system_drive();
        if let Some(e) = trim_drive_refusal(drive, &system) { return Some(e); }
    }
    let entry = match super::engines::resolve_for_run(cfg) {
        Ok(entry) => entry,
        Err(e) => return Some(e),
    };
    if let Err(e) = super::engines::check_run(entry, cfg) { return Some(e); }
    let existing_file = matches!(cfg.target, Some(BenchTarget::ExistingFile { .. }));
    for row in &rows {
        if let Err(e) = super::engines::check_row(entry, row, &cfg.pattern, is_physical, existing_file) { return Some(e); }
    }
    if let Some(e) = rows.iter().find_map(|t| row_refusal(t, cfg, is_physical)) {
        return Some(e);
    }
    // row_refusal returns early for a phase step, so a recovery gap's knobs (check_knobs) are checked here.
    drive_map_recovery_rows(cfg).iter().find_map(|t| check_knobs(t, &cfg.tuning, cfg.sync_q1).err())
}

/// A burst run with a sweep is refused before any I/O: sweep rows are not planned by the burst protocol and
/// their writes are not on the run's write budget. Pure.
pub(super) fn burst_sweep_refusal(cfg: &BenchConfig) -> Option<String> {
    if cfg.burst_protocol && cfg.sweep.is_some() {
        return Some("Refused: a burst run cannot have a sweep: sweep rows are not planned by the burst protocol and their writes are not on the run's write budget. Turn the burst protocol off or remove the sweep.".into());
    }
    None
}

fn quiet_gate_skip_is_read_only_existing(existing: bool, tests: &[TestSpec]) -> bool {
    existing && !tests.is_empty() && tests.iter().all(|test| test.read_pct == 100)
}

fn nonquiet_override_is_file_only(physical: bool, existing: bool, tests: &[TestSpec]) -> bool {
    !physical && !existing && !tests.is_empty()
}

fn quiet_gate_failure_is_overrideable(reason: &str) -> bool {
    reason.starts_with("CPU quiet gate failed (") || reason.starts_with("Disk quiet gate failed (")
}

fn mark_results(results: &mut [TestResult], mark: &str) {
    for result in results {
        if !result.flags.iter().any(|flag| flag == mark) {
            result.flags.push(mark.into());
            result.flags.sort();
        }
    }
}

#[cfg(test)]
mod quiet_skip_tests {
    use super::*;

    #[test]
    fn the_between_tests_pause_reads_the_list_the_loop_walks() {
        // the original `cfg.tests` and the run's `rows` differ when the burst plan drops cells or a
        // sweep replaces the list, so the next-row delay must be read from `rows`, not from `cfg.tests`.
        let plain = TestSpec { name: "a".into(), ..TestSpec::default() };
        let delayed = TestSpec { name: "b".into(), delay_s: Some(30), ..TestSpec::default() };
        let original = vec![plain.clone(), delayed.clone()];
        let filtered = vec![plain.clone(), plain.clone()];
        assert!(next_row_has_delay(&original, 0), "the original list says row 1 waits");
        assert!(!next_row_has_delay(&filtered, 0), "the filtered list the loop walks has no wait before its row 1: the between-tests pause runs");
        assert!(!next_row_has_delay(&filtered, 1), "no next row, no delay");
        assert!(!next_row_has_delay(&[], 0));
        let skipped_first = vec![delayed.clone(), plain];
        assert!(!next_row_has_delay(&skipped_first, 0));
        assert!(next_row_has_delay(&[TestSpec::default(), delayed], 0));
    }

    #[test]
    fn quiet_gate_waiver_only_allows_read_only_existing_file_rows() {
        let read = TestSpec { read_pct: 100, ..TestSpec::default() };
        let mixed = TestSpec { read_pct: 99, ..TestSpec::default() };
        assert!(quiet_gate_skip_is_read_only_existing(true, std::slice::from_ref(&read)));
        assert!(!quiet_gate_skip_is_read_only_existing(false, std::slice::from_ref(&read)));
        assert!(!quiet_gate_skip_is_read_only_existing(true, &[]));
        assert!(!quiet_gate_skip_is_read_only_existing(true, &[read, mixed]));
    }

    #[test]
    fn quiet_gate_waiver_cannot_be_set_in_bench_config_json() {
        let cfg: BenchConfig = serde_json::from_str(
            r#"{"size_mb":0,"secs":5,"tests":[],"label":"read-only","skip_quiet_gate":true,"acknowledge_nonquiet_file_target":true}"#,
        )
        .unwrap();
        assert!(!cfg.skip_quiet_gate, "only the explicit CLI flag may set this waiver");
        assert!(!cfg.acknowledge_nonquiet_file_target, "the nonquiet acknowledgement is CLI-only");
    }

    #[test]
    fn noisy_run_acknowledgement_is_limited_to_created_file_targets() {
        let write = TestSpec { read_pct: 0, ..TestSpec::default() };
        assert!(nonquiet_override_is_file_only(false, false, std::slice::from_ref(&write)));
        assert!(!nonquiet_override_is_file_only(true, false, std::slice::from_ref(&write)));
        assert!(!nonquiet_override_is_file_only(false, true, std::slice::from_ref(&write)));
        assert!(!nonquiet_override_is_file_only(false, false, &[]));
    }

    #[test]
    fn noisy_run_acknowledgement_only_covers_measured_load_failures() {
        assert!(quiet_gate_failure_is_overrideable("CPU quiet gate failed (median 13.5%)"));
        assert!(quiet_gate_failure_is_overrideable("Disk quiet gate failed (11 MB/s)"));
        assert!(!quiet_gate_failure_is_overrideable("CPU quiet gate unavailable; no test started"));
    }

    #[test]
    fn noisy_run_rows_are_marked_contaminated_once() {
        let mut rows = [TestResult { flags: vec!["host_limited".into()], ..Default::default() }];
        mark_results(&mut rows, "quiet_gate_failed");
        mark_results(&mut rows, "quiet_gate_failed");
        assert_eq!(rows[0].flags, vec!["host_limited", "quiet_gate_failed"]);
    }
}

/// SNIA PTS 2.0.2 clause 1.1: the PTS measures block I/O at the device level, not file-system I/O in the host OS, so a
/// PTS run is always unbuffered (the OS file cache bypassed); forced before the engine is picked, so no profile can turn it
/// off. Write-through is left as the profile set it: it is not part of the PTS method, and on Linux (O_DSYNC) it puts FUA
/// on every write, which bypasses the drive's volatile write cache that clause 3.7 sets per test (WCE for PTS-C).
pub(crate) fn apply_pts_io_rules(cfg: &mut BenchConfig) {
    if cfg.pts.is_some() { cfg.unbuffered = true; }
}

/// The departure write-through makes from clause 3.7 on this OS, if any (Linux: FUA on every write; Windows sends no FUA
/// for FILE_FLAG_WRITE_THROUGH on StorNVMe, measured on G: 2026-12-13, so it is only noted there).
pub(crate) fn pts_write_through_note(write_through: bool) -> Option<String> {
    if !write_through { return None; }
    Some(if cfg!(target_os = "linux") {
        "3.7: write-through was on: on Linux every write carries FUA, so the drive's volatile write cache is bypassed whatever WCE/WCD state the test sets".into()
    } else {
        "write-through was on (FILE_FLAG_WRITE_THROUGH); on this Windows storage stack it sends no FUA to the drive, so the 3.7 write cache state is unchanged".into()
    })
}

pub fn run_synced(mut cfg: BenchConfig, stop: Arc<AtomicBool>, emit: impl Fn(BenchEvent) + Send + Sync + 'static, rv: Option<Arc<crate::bench_group::Rendezvous>>) {
    // Phase changes are sent just before the real event that causes them (see phase_events).
    let emit = super::phase_events::with_phases(emit);
    let _leave = rv.as_ref().map(|r| crate::bench_group::LeaveGuard::new(r.clone())); // however this run ends, the others stop waiting for it
    apply_pts_io_rules(&mut cfg);
    let picked = super::engines::resolve_for_run(&cfg);
    if matches!(picked, Ok(entry) if matches!(entry.kind, super::engines::Kind::External { .. })) && !cfg.no_retest {
        let note = "automatic stall retest is not applied: external tools do not report MapIO's per-second stall windows".to_string();
        if !cfg.not_applied.contains(&note) { cfg.not_applied.push(note); }
    }
    // The completion loop is part of MapIO's own engine and most profiles name one: an outside engine has its own.
    if matches!(picked, Ok(entry) if matches!(entry.kind, super::engines::Kind::External { .. })) && cfg.tuning.loop_mode != LoopMode::default() {
        cfg.tuning.loop_mode = LoopMode::default();
        let note = "the completion loop is not applied: it belongs to MapIO's own engine, and the outside tool uses its own".to_string();
        if !cfg.not_applied.contains(&note) { cfg.not_applied.push(note); }
    }
    if let (Ok(entry), Some(_)) = (&picked, cfg.io_engine.as_ref()) {
        if let super::engines::Kind::Internal { sync_q1 } = entry.kind { cfg.sync_q1 = sync_q1; }
    }
    let workload_seed = cfg.seed.unwrap_or_else(seed);
    // An outside engine picks its own offsets: a seed it was not asked for is neither passed on nor recorded.
    let outside = matches!(&picked, Ok(entry) if matches!(entry.kind, super::engines::Kind::External { .. }));
    if !outside { cfg.seed = Some(workload_seed); }
    // A PTS run builds its own steps from the standard (crate::pts); any listed tests are not run.
    if cfg.pts.is_some() {
        cfg.tests.clear();
        cfg.sprandom = false;
    }
    let pts_report: std::cell::RefCell<Option<crate::pts::PtsReport>> = std::cell::RefCell::new(None);
    let manifest = std::cell::RefCell::new(crate::manifest::Manifest::empty());
    let collect_end = std::cell::Cell::new(false);
    manifest.borrow_mut().seed = if outside { crate::manifest::unknown("the outside engine picks its own offsets") } else { crate::manifest::Field::Known(workload_seed) };
    {
        let mut m = manifest.borrow_mut();
        m.started_by = run_context::started_by();
        m.launched_from = run_context::launched_from();
        m.parent_process = run_context::parent_process();
        m.start_control = run_context::start_control(cfg.start_control.as_ref());
    }
    let emit = Arc::new(emit);
    #[cfg(windows)]
    let drive = cfg.drive.trim().trim_end_matches('\\').to_ascii_uppercase();
    #[cfg(not(windows))]
    let drive = {
        let s = cfg.drive.trim();
        if s == "/" { "/".to_string() } else { s.trim_end_matches('/').to_string() }
    };
    // Existing-file target: the drive (quiet checks, drive record) comes from the file's path, never from `cfg.drive`.
    let existing: Option<ExistingTarget> = match &cfg.target {
        Some(BenchTarget::ExistingFile { path, contents_known_valid }) => Some(ExistingTarget { path: PathBuf::from(path.trim()), contents_declared_valid: *contents_known_valid }),
        _ => None,
    };
    let drive = match &existing {
        Some(t) => existing::drive_of(&t.path.to_string_lossy(), cfg!(windows)),
        None => drive,
    };
    let traffic_total = Arc::new(std::sync::Mutex::new(Traffic::default()));
    // The run's error log (every failed request of every pass), in the folder the host saves results in. The file is
    // made on the first failure only.
    let error_log: Option<Arc<ErrorLog>> = cfg.error_log_dir.clone().map(|d| Arc::new(ErrorLog::new(d)));
    let progress = std::sync::Mutex::new(Vec::<TestResult>::new());
    // The gaps really used (clamped), as the record states them.
    let g = gaps(&cfg);
    // Measurement context: the drive's identity is looked up once the letter has passed check_drive.
    let os_build = sys::os_build();
    let ident: std::cell::OnceCell<DriveRecord> = std::cell::OnceCell::new();
    // A file target's whole physical disk size in bytes (0 = unknown), for the burst budget's fast-cache table match.
    let file_disk_bytes = std::cell::Cell::new(0u64);
    let phys_disk_no = match cfg.target {
        Some(BenchTarget::Physical { disk_number, .. }) => Some(disk_number),
        _ => None,
    };
    let collect_target = phys_disk_no.map(|n| format!("PhysicalDrive{n}")).unwrap_or_else(|| collector_target(&drive));
    let preconditioned = std::cell::Cell::new(false);
    // Interference already noted when this run reached its gate (an earlier drive of a group): not this run's to record.
    let ack_carried = std::cell::Cell::new(false);
    let quiet_gate_bypassed = std::cell::Cell::new(false);
    let quiet_gate_unchecked = std::cell::Cell::new(false);
    // What the run holds on a raw target (on Windows the disk, offline). Released in `snapshot`, which every way of ending
    // goes through, so a failure to put the disk back is part of the result; a panic's unwind drops it here instead.
    let vol_locks: std::cell::RefCell<Option<sys::VolumeLocks>> = std::cell::RefCell::new(None);
    // The command that may have reached the drive was a Sanitize (not a Format): every hold text says so.
    let sanitize_unverified = std::cell::Cell::new(false);
    // A Format may have reached the drive and its state is not verified: the run's end keeps the disk offline (with its marker)
    // instead of bringing it online with an unknown sector size.
    let format_unverified = std::cell::Cell::new(false);
    // (disk number, Windows serial, Identify serial, new sector bytes) once the Format changed the size and Windows reported it.
    let format_changed: std::cell::RefCell<Option<(u32, String, String, u32)>> = std::cell::RefCell::new(None);
    // Read-only drive snapshots: before the first pass (set below) and after the last (taken in `snapshot`). Never refuses.
    let probe_start: std::cell::RefCell<Option<super::probe_record::ProbeSnapshot>> = std::cell::RefCell::new(None);
    // SMART before and after the run (never during it) and 1 Hz hwmon temperatures during it (Linux NVMe).
    let smart_before: std::cell::RefCell<Option<crate::bench_schema::SmartSnapshot>> = std::cell::RefCell::new(None);
    let smart_after: std::cell::RefCell<Option<crate::bench_schema::SmartSnapshot>> = std::cell::RefCell::new(None);
    #[cfg(target_os = "linux")]
    let smart_ctrl: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    #[cfg(windows)]
    let smart_disk: std::cell::Cell<Option<u32>> = std::cell::Cell::new(None);
    // the series files this run wrote (every row attempt's, finished or not) and the tag in their names.
    let tel_files: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    // Phase steps of this run (`BenchRun::phase_steps`), and the ordered row plan, written only when a phase step exists.
    let phase_log: std::cell::RefCell<Vec<super::result::PhaseStepRecord>> = std::cell::RefCell::new(Vec::new());
    let row_plan: Vec<super::result::PlannedRow> = planned_rows(&cfg.tests);
    // The waits for a quiet drive of this run; `not_quiet` is on while the last one ended without one.
    let idle_waits: std::cell::RefCell<Vec<super::idle_wait::IdleWait>> = std::cell::RefCell::new(Vec::new());
    let not_quiet = std::cell::Cell::new(false);
    let keep_wait = |w: super::idle_wait::IdleWait| {
        not_quiet.set(w.outcome.is_unproven());
        let go_on = w.outcome != super::idle_wait::Outcome::Stopped;
        idle_waits.borrow_mut().push(w);
        go_on
    };
    // Erase progress and waits are said from far below this function: they reach the UI as this run's events.
    let status_row = std::rc::Rc::new(std::cell::Cell::new((0usize, 1usize)));
    let _status = {
        let (em, row) = (emit.clone(), status_row.clone());
        super::run_status::set(move |s| {
            let ((index, total), name) = (row.get(), s.text.clone());
            em(match s.wait {
                Some((remaining_s, total_s)) => BenchEvent::Idle { index, total, name, remaining_s, total_s },
                None => BenchEvent::Start { index, total, name },
            });
        })
    };
    let run_tag_held = super::telemetry::RunTag::new();
    // Format 2: the series files this run opens are listed from here on (a run's passes all run on this thread).
    let _ = super::timeline::take_opened();
    let run_tag = run_tag_held.0;
    let run_id = super::run_journal::allocate_id();
    #[cfg(test)]
    let journal_root = std::env::var_os("MAPIO_TEST_DIR").filter(|v| !v.is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| super::profile_guard::data_dir().join("run-journals"));
    #[cfg(not(test))]
    let journal_root = super::profile_guard::data_dir().join("run-journals");
    let journal_result = super::run_journal::RunJournal::start(&journal_root, run_id, &cfg, drive.clone());
    let run_id = journal_result.as_ref().map_or(run_id, |j| j.id);
    let journal_fault = std::cell::RefCell::new(journal_result.as_ref().err().cloned());
    let journal = std::cell::RefCell::new(journal_result.ok());
    let checkpoint = |write: &dyn Fn(&super::run_journal::RunJournal) -> Result<(), String>| {
        let result = journal.borrow().as_ref().ok_or_else(|| "run journal unavailable".to_string()).and_then(write);
        if let Err(e) = &result { journal_fault.borrow_mut().get_or_insert_with(|| e.clone()); }
        result
    };
    let finish_journal = |outcome, error: Option<String>| {
        if let Some(j) = journal.borrow_mut().as_mut() {
            let report = pts_report.borrow().as_ref().map(serde_json::to_value).transpose();
            if let Err(e) = report.map_err(|e| e.to_string()).and_then(|pts| j.finish_with_pts(outcome, error, pts)) { journal_fault.borrow_mut().get_or_insert(e); }
        }
    };
    // Burst protocol: the passes and gap the calibration planned (None = the run's own), read by the run record.
    let burst_plan: std::cell::Cell<Option<(u32, u64)>> = std::cell::Cell::new(None);
    // Drive map: the cells the sector filter skipped, with reasons, read by the run record.
    let skipped_cells: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
    let snapshot = |status: &str, error: Option<&str>| {
        let hold_end = match vol_locks.borrow_mut().take() {
            // Linux: the O_EXCL hold ends only when every worker's I/O is proven finished; otherwise it is kept (see `release`).
            #[cfg(unix)]
            Some(l) => match l.release(traffic_total.lock().unwrap_or_else(|e| e.into_inner()).leaked) {
                Ok(()) => HoldEnd::NotHeld,
                Err(e) => HoldEnd::Kept(e),
            },
            #[cfg(not(unix))]
            Some(l) if l.holds_offline() => {
                let reason = hold_reason(traffic_total.lock().unwrap_or_else(|e| e.into_inner()).leaked, format_unverified.get(), format_changed.borrow().is_some()).map(|r| if sanitize_unverified.get() { sanitize_reason(r) } else { r });
                let finished = l.finish_with(reason);
                // A verified size change: the disk stays offline until the app's own check (rescan, serial, new size) passes.
                let finished = match (reason, format_changed.borrow().clone()) {
                    (Some(super::offline::HoldReason::FormatChanged), Some((disk, serial, ident, want))) => {
                        eprintln!("MapIO: verify and bring online: PhysicalDrive{disk}, expecting {want}-byte sectors");
                        super::offline::global().bring_online_verified(&serial, || {
                            let log = verify_formatted(disk, &serial, &ident, want)?;
                            for l in &log {
                                eprintln!("MapIO: verify: {l}");
                            }
                            Ok(())
                        })
                    }
                    _ => finished,
                };
                match finished {
                    Ok(super::offline::Was::Offline) => HoldEnd::Restored,
                    Ok(super::offline::Was::Online) => HoldEnd::Lost,
                    Ok(super::offline::Was::Gone) => HoldEnd::Gone,
                    Ok(super::offline::Was::Moved) => HoldEnd::Moved,
                    Err(e) => HoldEnd::RestoreFailed(e),
                }
            }
            // A disk the user had offline: a Format that may have changed it still raises a notice and is never brought online.
            #[cfg(not(unix))]
            Some(l) => match hold_reason(false, format_unverified.get(), format_changed.borrow().is_some()).map(|r| if sanitize_unverified.get() { sanitize_reason(r) } else { r }) {
                Some(r) => match l.finish_with(Some(r)) {
                    Err(e) => HoldEnd::RestoreFailed(e),
                    Ok(_) => HoldEnd::NotHeld,
                },
                None => HoldEnd::NotHeld,
            },
            _ => HoldEnd::NotHeld,
        };
        let error = combine_run_error(error, match &hold_end {
            HoldEnd::RestoreFailed(e) => Some(e.as_str()),
            #[cfg(unix)]
            HoldEnd::Kept(e) => Some(e.as_str()),
            HoldEnd::Moved if sanitize_unverified.get() => Some(MOVED_MESSAGE_SANITIZE),
            HoldEnd::Moved if format_unverified.get() || format_changed.borrow().is_some() => Some(MOVED_MESSAGE_FORMAT),
            HoldEnd::Moved => Some(MOVED_MESSAGE),
            _ => None,
        });
        if collect_end.replace(false) { crate::manifest::collect(&collect_target, true, &mut manifest.borrow_mut()); }
        let engines: std::collections::BTreeSet<String> = progress.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(|r| r.engine.clone()).collect();
        if !engines.is_empty() { manifest.borrow_mut().engine = crate::manifest::Field::Known(engines.into_iter().collect::<Vec<_>>().join(", ")); }
        // The ack was true when given; the collector tells a paused desktop if another desktop started tracing again, and a
        // lost link means we cannot know. Interference seen before this run began (an earlier drive of a group) is not
        // this run's: that run is refused at the gate instead.
        let mut results = progress.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if quiet_gate_bypassed.get() {
            mark_results(&mut results, "quiet_gate_failed");
        }
        if quiet_gate_unchecked.get() {
            mark_results(&mut results, "quiet_gate_unchecked");
        }
        // A Linux run that did not pause the collector (tracking_active set, or a caller that did not ask) is valid only with this note.
        if matches!(&manifest.borrow().collector_ack, crate::manifest::Field::Known(a) if a.starts_with("not_checked")) {
            for r in results.iter_mut() { if !r.flags.iter().any(|f| f == "collector_unchecked") { r.flags.push("collector_unchecked".into()); } }
        }
        if !ack_carried.get() {
            if let Some(why) = crate::quiet::interference() {
                manifest.borrow_mut().collector_ack = crate::manifest::Field::Known(format!("confirmed_stopped, then {why}"));
                for r in results.iter_mut() { if !r.flags.iter().any(|f| f == "collector_interference") { r.flags.push("collector_interference".into()); } }
            }
        }
        // Said only when it was true at the end: an old run, a read run or a disk that was offline already never says it.
        let format_hold = format_unverified.get() || format_changed.borrow().is_some();
        let _ = apply_hold_end_for(&mut results, &hold_end, format_hold, sanitize_unverified.get());
        let t = *traffic_total.lock().unwrap_or_else(|e| e.into_inner());
        if status != "running" && smart_after.borrow().is_none() {
            #[cfg(target_os = "linux")]
            if let Some(c) = smart_ctrl.borrow().as_deref() {
                *smart_after.borrow_mut() = crate::linux_smart::snapshot(c, now_ms());
            }
            #[cfg(windows)]
            if let Some(n) = smart_disk.get() {
                *smart_after.borrow_mut() = crate::win_smart::snapshot(n, now_ms());
            }
        }
        // The end snapshot is taken only when the start one was (a run that never reached its target has neither).
        let probe_end = probe_start.borrow().as_ref().map(|_| super::probe_record::run_snapshot(phys_disk_no, &drive));
        super::burst_protocol::name_cliff_causes(&mut results);
        let partial_rows = burst_partial_rows(cfg.burst_protocol, &results);
        BenchRun {
            schema_version: crate::bench_schema::SCHEMA_VERSION,
            legacy_downsampled: false,
            smart_before: smart_before.borrow().clone(),
            smart_after: smart_after.borrow().clone(),
            external_engine: None,
            format_version: RESULT_FORMAT_VERSION,
            probe_start: probe_start.borrow().clone(),
            probe_end,
            manifest: Some(manifest.borrow().clone()),
            id: run_id,
            durable_outcome: match status { "completed" if partial_rows.is_empty() => super::DurableOutcome::Complete, "completed" | "stopped" => super::DurableOutcome::Partial, _ => super::DurableOutcome::Failed },
            partial_rows,
            journal_file: journal.borrow().as_ref().map(|j| j.path().to_string_lossy().into_owned()),
            last_durable_age_ms: journal.borrow().as_ref().map(|j| j.durable_age_ms()),
            storage_fault: journal_fault.borrow().clone(),
            fixture_only: false,
            label: cfg.label.clone(),
            category: cfg.category.clone(),
            cell: cfg.cell,
            headline_policy: cfg.headline_policy,
            drive: drive.clone(),
            when: now_ms(),
            size_mb: cfg.size_mb,
            secs: cfg.secs,
            unbuffered: cfg.unbuffered,
            write_through: cfg.write_through,
            warmup: cfg.warmup,
            gap_ms: burst_plan.get().map_or(g.between_tests, |(_, gap)| gap),
            pass_gap_ms: cfg.pass_gap_ms.map(|_| g.between_passes),
            pts: pts_report.borrow().clone(),
            repeat: burst_plan.get().map_or(cfg.repeat, |(passes, _)| passes).max(1),
            io_engine: cfg.io_engine.clone(),
            pattern: cfg.pattern.clone(),
            affinity: cfg.affinity,
            affinity_start: if cfg.affinity == Affinity::None { 0 } else { cfg.affinity_start },
            affinity_list: cfg.affinity_list.clone(),
            numa: (cfg.numa != NumaPlacement::None).then(|| cfg.numa.name()),
            large_pages: cfg.large_pages,
            separate_buffers: cfg.separate_buffers,
            sync_q1: cfg.sync_q1,
            tracking_active: cfg.tracking_active,
            group: cfg.group.clone(),
            per_entry_stamp: cfg.per_entry_stamp,
            seed: cfg.seed,
            sprandom: cfg.sprandom || cfg.tests.iter().any(|t| t.is_sprandom()),
            tuning: cfg.tuning,
            app_version: APP_VERSION.to_string(),
            timing_basis: TIMING_BASIS.to_string(),
            method: cfg.method.clone().unwrap_or_default(),
            burst_protocol: cfg.burst_protocol,
            skipped_cells: skipped_cells.borrow().clone(),
            drive_map_rotate: cfg.drive_map_rotate,
            os_build: os_build.clone(),
            drive_model: ident.get().map(|i| i.model.clone()),
            drive_revision: ident.get().map(|i| i.revision.clone()),
            drive_bus: ident.get().map(|i| i.bus.clone()),
            drive_serial_hash: ident.get().map(|i| i.serial_hash.clone()),
            prepare_bytes_w: t.prepared,
            total_bytes_r: t.read,
            total_bytes_w: t.written,
            buffers_leaked: t.leaked,
            disk_left_offline: matches!(hold_end, HoldEnd::RestoreFailed(_) | HoldEnd::Moved),
            disk_hold_format: matches!(hold_end, HoldEnd::RestoreFailed(_) | HoldEnd::Moved) && !sanitize_unverified.get() && (format_unverified.get() || format_changed.borrow().is_some()),
            disk_hold_sanitize: matches!(hold_end, HoldEnd::RestoreFailed(_) | HoldEnd::Moved) && sanitize_unverified.get(),
            preconditioned: preconditioned.get(),
            // Flushed before the run is reported, however it ends (a CLI exits right after the final event).
            error_log: error_log.as_ref().and_then(|l| {
                let _ = l.flush(); // a failure here is in the summary's `write_error`
                l.summary()
            }),
            not_applied: cfg.not_applied.clone(),
            drive_telemetry: cfg.drive_telemetry,
            telemetry_files: tel_files.borrow().clone(),
            phase_steps: phase_log.borrow().clone(),
            idle_waits: idle_waits.borrow().clone(),
            row_plan: row_plan.clone(),
            series_files: super::timeline::opened_so_far(),
            status: status.into(),
            error,
            results,
        }
    };
    let fail_as = |status: String, e: String| {
        let leaked = traffic_total.lock().unwrap_or_else(|x| x.into_inner()).leaked;
        let e = if leaked && !e.ends_with(RESTART_NOTE) { format!("{e}{RESTART_NOTE}") } else { e };
        finish_journal(super::DurableOutcome::Failed, Some(e.clone()));
        let run = snapshot(&status, Some(&e));
        let error = run.error.clone().unwrap_or(e); // the run's own error, with a failed disk restore added
        emit(BenchEvent::Failed { run, error })
    };
    let fail = |e: String| fail_as("failed".into(), e);
    // A quiet-gate refusal (no test started): the status says `refused: <reason>` so a caller never reads it as a failed run.
    let refuse = |e: String| fail_as(quiet_refusal_status(&e), e.clone());
    let start_error = journal_fault.borrow().clone();
    if let Some(error) = start_error { return refuse(error); }
      #[cfg(feature = "gui")]
      if let Err(error) = super::validate_expected_target_identity(&cfg) { return fail(error); }
    let stopped = || {
        finish_journal(super::DurableOutcome::Partial, None);
        let error = journal_fault.borrow().clone();
        if let Some(error) = error {
            emit(BenchEvent::Failed { run: snapshot("failed", Some(&error)), error });
        } else {
            emit(BenchEvent::Stopped { run: snapshot("stopped", None) });
        }
    };
    let is_physical = matches!(cfg.target, Some(BenchTarget::Physical { .. }));
    if let Some(p) = cfg.pts.as_ref().filter(|p| p.strict) {
        if !is_physical { return fail("Strict PTS needs an explicitly confirmed physical drive. A file run is available in custom mode.".into()); }
        if cfg.write_through || cfg.dev_skip_quiet_gate || cfg.pattern != "random" || p.active_range_gib.is_some()
            || p.wipc_cap_secs.is_some() || p.cell_secs.unwrap_or(60) != 60 || p.wsat_max_hours.unwrap_or(6) != 6
            || p.lba_format.is_some() || cfg.sweep.is_some() || cfg.burst_protocol {
            return fail("Strict PTS needs the standard range, timings, random data and quiet checks. Disable write-through, format changes, burst protocol and custom sweeps.".into());
        }
    }
    // A file run's drive is snapshotted here, before anything is created or written. A raw run takes its own in the target block.
    if !is_physical {
        let snap = super::probe_record::run_snapshot(None, &drive);
        // A file run refuses only when a holder has the test file itself open. Other open files on the volume are recorded.
        let refusal = existing.as_ref().and_then(|t| super::probe_record::file_blocker_refusal(&snap, &t.path.to_string_lossy()));
        *probe_start.borrow_mut() = Some(snap);
        if let Some(e) = refusal {
            return fail(e);
        }
    }
    crate::drive_thermal::reset_query_gate();
    if let Some(BenchTarget::File { drive: explicit }) = &cfg.target {
        if !file_target_matches(&drive, explicit.trim()) { return fail("Selected path and explicit file target do not match; no test started.".into()); }
    }
    // the telemetry folder is checked before anything else is opened (missing, a link, or on the drive under test).
    let tel_dir = if cfg.drive_telemetry {
        // the Linux raw switch is checked before the raw device is looked up for the same-drive check.
        #[cfg(unix)]
        if is_physical {
            if let Err(e) = linux_raw_switch_check(LINUX_RAW_READS_ENABLED) {
                return fail(e);
            }
        }
        let target = telemetry_target(&cfg, &drive, existing.as_ref().map(|t| t.path.as_path()));
        match super::telemetry::check_dir(cfg.telemetry_dir.as_deref(), |d| super::telemetry::same_volume(d, &target)) {
            Ok(d) => Some(d),
            Err(e) => return fail(e),
        }
    } else {
        None
    };
    // Each pass's full-resolution series file goes to the same host folder, checked the same way (never on the drive under
    // test). No usable folder never refuses the run: the reason is kept and reported when the pass has no series file.
    let series_dir: Result<PathBuf, String> = match &tel_dir {
        Some(d) => Ok(d.clone()),
        None if cfg.telemetry_dir.is_none() => Err("no series folder was given".into()),
        None => {
            let target = telemetry_target(&cfg, &drive, existing.as_ref().map(|t| t.path.as_path()));
            super::telemetry::check_dir(cfg.telemetry_dir.as_deref(), |d| super::telemetry::same_volume(d, &target))
        }
    };
    // Every refusal of an existing-file target happens here: before the drive check, before the quiet check, before anything
    // is opened for I/O. Every write spec is refused here; the opened handle's real path must equal the typed one.
    let existing_checked = match &existing {
        Some(t) => match existing::validate(t, test_bytes(cfg.size_mb), &cfg.tests, cfg.sprandom, cfg.tuning.prealloc) {
            Ok(c) => Some(c),
            Err(e) => return fail(e),
        },
        None => None,
    };
    if cfg.dev_skip_quiet_gate && cfg.pts.is_none() {
        return fail("dev_skip_quiet_gate applies only to a SNIA PTS run; the quiet gate was not skipped and no test started.".into());
    }
    if cfg.skip_quiet_gate {
        if !cfg!(windows) {
            return fail("The quiet-gate waiver is available only for Windows read-only comparisons.".into());
        }
        if !quiet_gate_skip_is_read_only_existing(existing.is_some(), &cfg.tests) {
            return fail("The quiet-gate waiver requires a read-only existing-file target and at least one 100% read row.".into());
        }
    }
    if cfg.acknowledge_nonquiet_file_target
        && (!cfg!(windows)
            || cfg.skip_quiet_gate
            || !nonquiet_override_is_file_only(is_physical, existing.is_some(), &cfg.tests))
    {
        return fail("The nonquiet acknowledgement is Windows-only and requires a created file target, at least one test row, and no read-only quiet-gate waiver.".into());
    }
    // Every replay row is checked before the drive, the file or any row is touched (a bad row stops the whole run).
    if let Some(e) = replay_refusal_at_start(&cfg.tests, is_physical, existing.is_some(), test_bytes(cfg.size_mb), cfg.trace_dir.as_deref()) {
        return fail(e);
    }
    if !is_physical {
        if let Err(e) = sys::check_drive(&drive) {
            return fail(e);
        }
        // Light lookup (two IOCTLs on handles with no access rights), not disk::identify(), which also runs PowerShell.
        // A folder target on a drive letter (G:\mapio-tests) identifies the disk behind that letter.
        #[cfg(windows)]
        let _ = ident.set(drive_record(crate::disk_identity::identity_for_letter(&drive_letter_root(&drive))));
        #[cfg(windows)]
        file_disk_bytes.set(crate::disk_identity::disk_bytes_for_letter(&drive_letter_root(&drive)).unwrap_or(0));
        // Linux file runs: the drive behind the file's device number, read from sysfs (read-only; never a device open).
        #[cfg(target_os = "linux")]
        let _ = ident.set(drive_record_sysfs(crate::manifest::linux_target_devno(&drive).and_then(|devno| crate::manifest::linux_identity_from(std::path::Path::new("/sys"), Some(devno)))));
        #[cfg(target_os = "linux")]
        file_disk_bytes.set(crate::manifest::linux_disk_bytes_from(std::path::Path::new("/sys"), crate::manifest::linux_target_devno(&drive)).unwrap_or(0));
    }
    if let Err(e) = check_pattern(&cfg.pattern) {
        return fail(e);
    }
    // Refuse unsupported legacy/API controls before preparing or writing a file.
    // Preallocation mode allocates the test file, so it is refused for a raw device; on Windows it needs the privilege.
    if cfg.tuning.prealloc && is_physical { return fail("Refused: preallocation mode applies to the test file, not a raw device.".into()); }
    if let Some(why) = super::trim_prealloc::prealloc_refusal(&cfg.tuning) { return fail(format!("Refused: {why}")); }
    if let Some(e) = spec::cycles_refusal(&cfg.tuning, sys::thread_cycles_available()) { return fail(e.into()); }
    // The passthrough engine needs a raw, uncached target; refused here, before anything is opened.
    if let Some(e) = spec::passthrough_run_refusal(&cfg.tuning, is_physical, cfg.sprandom || cfg.tests.iter().any(|t| t.is_sprandom()), cfg.unbuffered) { return fail(e); }
    // Calibrate the cycle clock before any worker starts (a one-time 50 ms on Linux, nothing on Windows).
    if cfg.tuning.cycles {
        if let Err(e) = sys::prepare_thread_cycles() { return fail(e.into()); }
    }
    // An affinity entry the platform cannot name, or that this machine does not have, is refused here, before any file is
    // prepared or opened. (The topology lists the machine's CPUs; on Windows it does not apply the process affinity mask or a
    // job-object limit, so a CPU this process may not run on can still pass here and fail when its worker pins.)
    for n in &cfg.affinity_list {
        if let Err(e) = cpu_from_list_entry(*n) { return fail(e); }
    }
    if !cfg.affinity_list.is_empty() {
        match read_topology() {
            Ok(t) => {
                if let Err(e) = check_affinity_list_present(&cfg.affinity_list, &t) { return fail(e); }
            }
            Err(e) => return fail(format!("Could not read the processor layout to check the affinity list: {e}")),
        }
    }
    // A sweep (`sweep.rs`) takes exactly one base row. Its plan is checked here, before any I/O; every row it makes is
    // checked with `row_refusal` before that row runs. A latency target on the base row belongs to a latency search.
    let mut sweep_driver: Option<SweepDriver> = None;
    if let Some(plan) = cfg.sweep.clone() {
        if let Some(e) = burst_sweep_refusal(&cfg) { return fail(e); }
        if let Some(e) = super::method::drive_map_refusal(&cfg) { return fail(e); }
        if cfg.tests.len() != 1 { return fail("Refused: a sweep needs exactly one test row as its base; remove the other rows.".into()); }
        if cfg.tests[0].latency_target_us.is_some() { return fail(format!("Refused: {}: a latency target is set on the row, but a sweep takes its latency target in the latency search (the sweep's own plan); clear the row's target.", cfg.tests[0].name)); }
        match SweepDriver::new(format!("sweep-{:08x}", cfg.seed.unwrap_or(0) as u32), cfg.tests[0].clone(), plan.clone()) {
            Ok(d) => sweep_driver = Some(d),
            Err(e) => return fail(format!("Refused: sweep: {e}.")),
        }
        // Every row the plan can reach passes its checks before the first row runs (a later step cannot refuse the sweep
        // after earlier rows were measured and saved). The size is the file the run would use.
        let plan_size = match &cfg.target {
            Some(BenchTarget::ExistingFile { path, .. }) => std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            _ => test_bytes(cfg.size_mb),
        };
        if let Some(e) = sweep_plan_refusal(&cfg, &plan, plan_size, is_physical) {
            return fail(format!("Refused: sweep: {e}"));
        }
    }
    // Outside start and stop control (`control.rs`): armed before any I/O, so a bad name or folder is refused here.
    let start_gate = match cfg.start_control.clone() {
        Some(ctl) => match control::Gate::arm(&ctl) {
            Ok(g) => Some(g),
            Err(e) => return fail(format!("Refused: start control: {e}.")),
        },
        None => None,
    };
    if let Some(e) = prepass_refusal(&cfg, is_physical, &drive) { return fail(e); }
    manifest.borrow_mut().target_kind = crate::manifest::Field::Known(if is_physical { "physical" } else { "file" }.into());
    {
        use crate::manifest::{unknown, Field};
        let mut m = manifest.borrow_mut();
        m.target_mode = Field::Known(if is_physical { "physical" } else if existing.is_some() { "existing_file" } else { "created_file" }.into());
        // MapIO can prove a file valid only when it filled the file itself. For an existing file the caller's word is recorded
        // apart (`contents_declared_by_caller`) and never turns this field true.
        m.contents_known_valid = match &existing {
            Some(_) => unknown("an existing file MapIO did not fill: it cannot tell whether every byte was ever written (see contents_declared_by_caller, unfilled_regions)"),
            None if is_physical => unknown("a raw disk is not filled by MapIO (only a verify run fills it)"),
            None if trim_makes_contents_unknown(&cfg.tests) => unknown("TRIM deallocated blocks of the test file during the run, so MapIO cannot say every block still holds the data it wrote"),
            None => Field::Known(true),
        };
        m.contents_declared_by_caller = match &existing {
            Some(t) => Field::Known(t.contents_declared_valid),
            None => unknown("not an existing-file run"),
        };
        if let (Some(_), Some(c)) = (&existing, &existing_checked) {
            m.target_size_bytes = Field::Known(c.len);
            m.target_mtime_ms = Field::Known(c.mtime_ms);
            m.target_path_hash = Field::Known(c.path_hash.clone());
            m.unfilled_regions = unknown("unknown: MapIO cannot see which regions of an existing file were never written");
            m.writer_check = match &existing_checked.as_ref().and_then(|c| c.writer_check_unknown.clone()) {
                None => Field::Known("no writer held the file open when the run started".into()),
                Some(why) => unknown(why),
            };
        } else {
            m.unfilled_regions = unknown("not an existing-file run");
            m.writer_check = unknown(writer_check_note(is_physical));
        }
    }
    manifest.borrow_mut().quiet_gate = crate::manifest::unknown("sampling CPU and disk before preparation");
    // The quiet gate. On Linux the collector must first have confirmed it stopped tracing (no-op elsewhere); the outcome
    // goes into the run record whether it passes or not. Tests use the thread switch; the CLI waiver is Windows-only and
    // was checked above for a read-only existing-file target.
    #[cfg(test)]
    let skip_quiet_for_test = SKIP_QUIET_GATE.with(|c| c.get());
    #[cfg(not(test))]
    let skip_quiet_for_test = false;
    let skip_quiet = skip_quiet_for_test || cfg.skip_quiet_gate;
    // The quiet check starts here (only when it will actually run; a waived or dev-skipped check is not a quiet phase).
    if !skip_quiet && !cfg.dev_skip_quiet_gate {
        emit(BenchEvent::Phase { phase: BenchPhase::Quiet });
    }
    if cfg.skip_quiet_gate {
        manifest.borrow_mut().collector_ack = crate::manifest::Field::Known("not_required: explicit Windows read-only comparison waiver".into());
    } else if skip_quiet_for_test {
        manifest.borrow_mut().collector_ack = crate::manifest::Field::Known("not_required: skipped by the test harness".into());
    } else if crate::quiet::active() {
        // A drive that follows one whose collector guarantee broke is refused: re-pausing per run is not done.
        if let Some(why) = crate::quiet::interference() {
            ack_carried.set(true);
            let e = format!("The collector's stopped acknowledgement no longer holds ({why}); no test started. Run the drives again.");
            manifest.borrow_mut().collector_ack = crate::manifest::Field::Known(format!("refused: {why} (before this run)"));
            manifest.borrow_mut().quiet_gate = crate::manifest::Field::Known(format!("failed: {e}"));
            return fail(e);
        }
        let ack = crate::quiet::await_collector_ack(&stop, std::time::Duration::from_secs(10));
        manifest.borrow_mut().collector_ack = crate::manifest::Field::Known(crate::quiet::ack_record(&ack));
        if let Err(f) = ack {
            let e = f.message();
            manifest.borrow_mut().quiet_gate = crate::manifest::Field::Known(format!("failed: {e}"));
            return if f == crate::quiet::AckFailure::UserStop { stopped() } else { fail(e) };
        }
    } else if cfg!(target_os = "linux") {
        // A collector may be tracing: nothing here told it to stop.
        let why = if cfg.tracking_active { "pause skipped by tracking_active in the config" } else { "this run did not ask the collector to pause" };
        manifest.borrow_mut().collector_ack = crate::manifest::Field::Known(format!("not_checked: {why}"));
    } else {
        manifest.borrow_mut().collector_ack = crate::manifest::Field::Known("not_required".into());
    }
    let gate = if cfg.dev_skip_quiet_gate {
        Ok(QuietVerdict::Quiet("skipped: the run setup turned the quiet gate off (development run of a PTS test)".to_string()))
    } else if cfg.skip_quiet_gate {
        Ok(QuietVerdict::Quiet("skipped by explicit CLI request for a read-only existing-file comparison".to_string()))
    } else if skip_quiet_for_test {
        Ok(QuietVerdict::Quiet("skipped by the test harness (thread switch)".to_string()))
    } else {
        quiet_gate_run(&drive, phys_disk_no, &stop, &cfg.quiet_gate)
    };
    match gate {
        Ok(QuietVerdict::Quiet(note)) => manifest.borrow_mut().quiet_gate = crate::manifest::Field::Known(note),
        // Warn (the default): the run goes on, its rows carry quiet_gate_failed and the record names the condition.
        Ok(QuietVerdict::NotQuiet(reason)) => {
            quiet_gate_bypassed.set(true);
            manifest.borrow_mut().quiet_gate = crate::manifest::Field::Known(format!("warned, run continues (rows flagged quiet_gate_failed): {reason}"));
        }
        Ok(QuietVerdict::Unchecked(reason)) => {
            quiet_gate_unchecked.set(true);
            manifest.borrow_mut().quiet_gate = crate::manifest::Field::Known(format!("not checked, run continues (rows flagged quiet_gate_unchecked): {reason}"));
        }
        Err(reason) if cfg.acknowledge_nonquiet_file_target && quiet_gate_failure_is_overrideable(&reason) => {
            quiet_gate_bypassed.set(true);
            manifest.borrow_mut().quiet_gate = crate::manifest::Field::Known(format!("failed; operator acknowledged exploratory nonquiet file-target run, rows flagged quiet_gate_failed: {reason}"));
        }
        Err(e) => { manifest.borrow_mut().quiet_gate = crate::manifest::Field::Known(format!("failed: {e}")); return if e == "stopped" { stopped() } else { refuse(e) }; }
    }
    if let Some(r) = &rv { if !r.wait(1, &stop) { return stopped(); } }
    crate::manifest::collect(&collect_target, false, &mut manifest.borrow_mut());
    collect_end.set(true);
    emit(BenchEvent::Begin { run: snapshot("running", None) });
    // The processor layout, read once, only when workers may be pinned. auto runs unpinned when it cannot be read.
    let topology = if cfg.affinity == Affinity::None && cfg.numa == NumaPlacement::None {
        None
    } else {
        match read_topology() {
            Ok(t) => Some(Arc::new(t)),
            Err(_) if cfg.affinity == Affinity::Auto && cfg.numa == NumaPlacement::None => None,
            Err(e) => return fail(format!("Could not read the processor layout to pin workers: {e}")),
        }
    };
    // Pinning and buffer placement are checked for every row the run can reach, a sweep's planned rows included, before
    // the target is held or the test file is written.
    let pre_rows: Vec<TestSpec> = pre_run_rows(&cfg).into_iter().filter(|t| !t.is_phase_step()).collect();
    // (user capacity, logical sector) of a raw target, for PTS.
    let pts_disk = std::cell::Cell::new((0u64, 0u64));
    let pts_vwc: std::cell::Cell<Option<bool>> = std::cell::Cell::new(None);
    let pts_edge: std::cell::Cell<u64> = std::cell::Cell::new(0);
    let mut _vwc_restore: Option<crate::purge::VwcRestore> = None;
    let mut cache_serial = String::new();
    let pts_health_disk: std::cell::Cell<Option<u32>> = std::cell::Cell::new(None);
    let pts_health_before: std::cell::RefCell<Option<crate::purge::HealthLog>> = std::cell::RefCell::new(None);
    let step_temps: std::cell::RefCell<Vec<(String, f64)>> = std::cell::RefCell::new(Vec::new());
    let purge_rec: std::cell::RefCell<Result<crate::purge::PurgeRecord, String>> = std::cell::RefCell::new(Err("the target is not a drive".into()));
    let (size, dir, path, mut folder, opts) = if let Some(BenchTarget::Physical { disk_number, ref serial }) = cfg.target {
        // the Linux switch is checked before anything opens or probes the device.
        #[cfg(unix)]
        if let Err(e) = linux_raw_switch_check(LINUX_RAW_READS_ENABLED) {
            return fail(e);
        }
        if let Err(e) = raw_write_needs_serial(disk_number, serial, raw_run_writes(&cfg)) {
            return fail(e);
        }
        let info = match sys::physical_info(disk_number) {
            Ok(i) => i,
            Err(e) => return fail(e),
        };
        if let Some(e) = raw_sprandom_refusal(&cfg, info.size, info.sector_size) { return fail(e); }
        // Verify on a raw target writes the stamped fill over the whole range first, so it is a write run: the raw write
        // gates (ERASE confirmation, volume lock or exclusive open) apply exactly as for a write row.
        let writable = raw_run_writes(&cfg);
        // Read-only drive snapshot before the first pass. The chosen serial may be the Windows serial or the NVMe Identify
        // serial: it is resolved to the Windows serial here, and every gate and open below compares that one.
        let start_probe = super::probe_record::take_disk_snapshot(disk_number);
        // A read run without a serial binds to the drive's own, read just now; a run that writes was refused above without one.
        // Every gate below compares against it. An empty serial from the drive is refused by resolve_chosen_serial.
        let chosen = chosen_or_live_serial(serial, &info.serial);
        let resolved = match super::probe_record::resolve_chosen_serial(&start_probe, &info.serial, &chosen) {
            Ok(s) => s,
            Err(e) => {
                *probe_start.borrow_mut() = Some(start_probe);
                return fail(e);
            }
        };
        let serial: &String = &resolved;
        // The Identify serial the chosen serial was matched against: it binds the Format to this drive on the Format's own handle.
        let probe_identify_serial: Option<String> = start_probe.identify.as_ref().map(|i| i.serial.clone()).filter(|s| !s.trim().is_empty());
        if let Err(e) = check_raw_gate(&info, writable, serial, cfg.confirm_token.as_deref()) {
            *probe_start.borrow_mut() = Some(start_probe);
            return fail(e);
        }
        if let Some(e) = super::probe_record::blocker_refusal(&start_probe, &super::disk_label(disk_number)) {
            *probe_start.borrow_mut() = Some(start_probe);
            return fail(e);
        }
        *probe_start.borrow_mut() = Some(start_probe);
        // Passthrough: the device must be an NVMe namespace the engine can address (Linux: /dev/ngXnY, a
        // kernel with uring_cmd and big ring entries, no metadata; Windows: NVMe bus, transfer limit). Read-only checks,
        // made before any lock, offline or I/O; refused with the reason.
        if cfg.tuning.engine == Engine::Passthrough {
            let max_bs = cfg.tests.iter().map(|t| t.bs).max().unwrap_or(0);
            if let Err(e) = sys::passthrough_target(disk_number, serial, &info, max_bs) {
                return fail(e);
            }
        }
        // Decided before anything is held: a run whose journal faulted or never started does not
        // hold the disk for a destructive phase step (sprandom, trim). Same policy as the step's own check (`phase_journal_refusal`);
        // a file target still meets it at the step, after the rows before it.
        let journal_refusal = cfg.tests.iter().find_map(|t| phase_journal_refusal(t, journal_fault.borrow().as_deref()));
        if let Some(e) = journal_refusal { return fail(e); }
        // The outside start comes before anything is held: a run waiting at its gate keeps the disk as it is (no lock, no
        // Linux exclusive open, no offline step). A stop sent while waiting ends the run here, with nothing to put back.
        if gate_precedes_hold(true) {
            if let Some(g) = start_gate.as_ref() {
                match g.wait_start(&stop, Duration::from_millis(50)) {
                    control::Waited::Started => {}
                    control::Waited::Stopped => return stopped(),
                    control::Waited::TimedOut => return fail(gate_timeout_message(g)),
                }
            }
        }
        // A requested LBA format is checked against the known format blocks before the disk is locked or taken offline.
        if let Some(t) = cfg.pts.as_ref().and_then(|p| p.lba_format) {
            if let Err(e) = crate::purge::check_requested_target(t) { return fail(e); }
        }
        if let Some(p) = cfg.pts.as_ref() {
            if p.strict {
                if info.logical_sector_size == 0 { return fail("Strict PTS needs a known logical sector size.".into()); }
                let issues = crate::pts::check_plan(p, info.size, u64::from(info.logical_sector_size));
                if !issues.is_empty() { return fail(format!("Strict PTS preflight: {}", issues.join(" / "))); }
            }
            // CBW's Table 13-1 sizes below 4 KiB need 512-byte sectors: refused before the lock and purge on the drive's current
            // sector when no LBA format change is asked. With a change, the target's data size is read from Identify Namespace
            // by the purge plan below and checked before the purge is sent (the format number is not assumed to mean 512 B);
            // the sector is checked again after the purge.
            if p.lba_format.is_none() {
                if let Some(e) = crate::pts::cbw_sector_refusal(p, u64::from(info.logical_sector_size)) { return fail(e); }
            }
        }
        // Windows only checks for volumes (and holds nothing) for writes; Linux takes the coordinator's O_EXCL open for reads too (EBUSY refuses a
        // mounted, Btrfs/ZFS, dm, md or swap-backed disk in any namespace).
        #[cfg(unix)]
        // The purge below runs only for a PTS run (`cfg.pts`), so that is the purge that may come next under this hold.
        match sys::lock_and_dismount_volumes_for(disk_number, serial, cfg.pts.is_some()) {
            Ok(l) => *vol_locks.borrow_mut() = Some(l),
            Err(e) => return fail(e),
        }
        #[cfg(not(unix))]
        if writable {
            match sys::lock_raw_target_volumes(disk_number, serial) {
                Ok(l) => *vol_locks.borrow_mut() = Some(l),
                Err(e) => return fail(e),
            }
        }
        // Whether volumes were checked is decided once, here, for the whole run: Linux always takes the exclusive open,
        // Windows only checks (and locks) when some test writes. Every test's flags follow this one value.
        #[cfg(unix)]
        let volumes_checked = true;
        #[cfg(not(unix))]
        let volumes_checked = writable;
        // PTS 3.2: Purge before pre-conditioning. Gate refusals (an untested drive) leave the run going, unpurged and
        // listed as a deviation; any failure after the Format could have been sent stops the run.
        if cfg.pts.is_some() {
            pts_health_disk.set(Some(disk_number));
            *pts_health_before.borrow_mut() = crate::purge::health(disk_number);
            let probe_ident = crate::purge::preflight(disk_number, None).ok();
            let before = probe_ident.as_ref().and_then(|p| p.2);
            cache_serial = probe_ident.as_ref().map(|p| p.0.serial.clone()).unwrap_or_default();
            pts_vwc.set(before);
            // PTS-E: write cache disabled; PTS-C: enabled (2.1). Set it, read it back, restore it when the run ends.
            let want = cfg.pts.as_ref().is_some_and(|p| p.class == crate::pts::PtsClass::Client);
            if cfg.pts.as_ref().is_some_and(|p| p.strict) && cache_serial.trim().is_empty() {
                return fail("Strict PTS needs a verified drive identity before changing the cache.".into());
            }
            if let Some(orig) = before.filter(|&b| b != want) {
                // The identity gate runs first: a refused target keeps its write cache setting, and set_vwc is never reached.
                let serial = probe_ident.as_ref().map(|p| p.0.serial.clone()).unwrap_or_default();
                match crate::purge::set_vwc_if_gated(|| crate::purge::identity_gate(disk_number, &serial), || {
                    // Register restoration before the command: a failed readback may follow a successful change.
                    _vwc_restore = Some(crate::purge::VwcRestore { identify_serial: serial.clone(), disk_number, original: orig });
                    crate::purge::set_vwc(disk_number, want)
                }) {
                    Ok(now) => {
                        // The cache setter returns the observed value.
                        pts_vwc.set(Some(now));
                        emit(BenchEvent::Start { index: 0, total: 1, name: format!("Write cache {} for the run (restored after)", if now { "enabled" } else { "disabled" }) });
                    }
                    Err(e) => emit(BenchEvent::Start { index: 0, total: 1, name: format!("Write cache not changed: {e}") }),
                }
            }
            if cfg.pts.as_ref().is_some_and(|p| p.strict) && (pts_vwc.get() != Some(want) || cache_serial.trim().is_empty()) {
                return fail("Strict PTS refused before purge: the required cache state or drive identity could not be verified.".into());
            }
            emit(BenchEvent::Start { index: 0, total: 1, name: cfg.erase.label().into() });
            let want_lbaf = cfg.pts.as_ref().and_then(|p| p.lba_format);
            let run_holds_disk = vol_locks.borrow().is_some();
            // One look at the drive decides the command (Format or Sanitize) and, for an LBA format change, the format that must result
            // (a target equal to the current format is refused here, before anything is sent). The hold is set from that plan, before the send,
            // and cleared only when the purge reports nothing was sent.
            let not_owned = vol_locks.borrow().as_ref().is_some_and(|l| l.guard_not_owned());
            let purge_result = match crate::purge::plan_purge(disk_number, probe_identify_serial.as_deref(), want_lbaf, cfg.erase) {
                Err(e) => Err(e),
                // The data size Identify lists for the requested LBA format is not 512 B: refused before anything is sent.
                Ok(plan) => match cfg.pts.as_ref().and_then(|p| crate::pts::cbw_target_sector_refusal(p, plan.want.as_ref().map(|w| w.bytes))) {
                Some(why) => Err(crate::purge::PurgeError::from(why)),
                None => {
                    let bound = vol_locks.borrow().as_ref().and_then(|l| l.bound_namespace());
                    let purge_run = |gate: &crate::bench::format_hold::SendGate<'_>| crate::purge::purge_user_data_at(disk_number, probe_identify_serial.as_deref(), want_lbaf, run_holds_disk, bound.as_deref(), &plan, gate);
                    let initial_hold = if plan.method.is_sanitize() { super::offline::HoldReason::SanitizeUnverified } else { super::offline::HoldReason::FormatUnverified };
                    match (purge_blocked_by_users_offline(not_owned), vol_locks.borrow().as_ref()) {
                        (Some(msg), _) => Err(crate::purge::PurgeError::from(msg)),
                        (None, Some(l)) => {
                            l.plan_sanitize(plan.armed);
                            l.with_format_hold(initial_hold, plan.want.clone(), purge_run, |e| e.format_sent, |r| r.sector_bytes_after > 0, |msg| crate::purge::PurgeError { msg, format_sent: false, sanitize: false }, |msg| crate::purge::PurgeError { msg, format_sent: true, sanitize: plan.method.is_sanitize() }, |rec| plan.check_record(rec))
                        }
                        // No hold to check the disk against: the purge does not run, so no gate is ever open.
                        (None, None) => Err(crate::purge::PurgeError::from(crate::purge::NO_HOLD_REFUSAL)),
                    }
                }
                },
            };
            match purge_result {
                Ok(rec) => {
                    // The sector size is not trusted until Windows confirms it below.
                    format_unverified.set(rec.sector_bytes_after > 0);
                    emit(BenchEvent::Start { index: 0, total: 1, name: format!("{} done in {:.1} s", rec.plain_name(), rec.seconds) });
                    super::idle_wait::owe(&[serial.as_str(), rec.identify_serial.as_str()], rec.plain_name(), rec.estimate_left_s());
                    *purge_rec.borrow_mut() = Ok(rec);
                }
                Err(e) if want_lbaf.is_some() => {
                    format_unverified.set(e.format_sent);
                    sanitize_unverified.set(e.format_sent && e.sanitize);
                    return fail(format!("LBA format change not completed; the run stops and does not continue unpurged. {} {}", if e.format_sent { "The erase command may have reached the drive; the disk is kept offline." } else { "No erase command was sent." }, e.msg));
                }
                // A gate refusal means the drive supports purge and the gate would not let it run. SNIA PTS 2.0.2 3.2 lets a run
                // continue unpurged only on a drive with no purge method, so a refused purge refuses the PTS run.
                Err(e) if crate::purge::purge_failure_continues(&e) => {
                    return fail(format!("PTS run refused: the purge was refused on a drive that supports purge, so the run does not continue unpurged (SNIA PTS 2.0.2 3.2). {}", e.msg));
                }
                Err(e) => {
                    format_unverified.set(e.format_sent);
                    sanitize_unverified.set(e.format_sent && e.sanitize);
                    return fail(format!("The secure erase before the test failed: {}", e.msg));
                }
            }
        }
        // The purge changed the drive's LBA format: Windows must report the new sector size before anything is sized from it.
        let info = match purge_rec.borrow().as_ref().ok().map(|r| r.sector_bytes_after).filter(|b| *b > 0) {
            Some(want) => {
                let mut seen: Option<u32> = None;
                let mut last_err = String::new();
                let mut got = None;
                for _ in 0..30 {
                    match sys::physical_info(disk_number) {
                        Ok(i) => {
                            let same_drive = crate::probe::serial_guard::normalize_serial(&i.serial) == crate::probe::serial_guard::normalize_serial(serial);
                            if same_drive {
                                seen = Some(i.logical_sector_size);
                            } else {
                                last_err = format!("the disk at {disk_name} now reports serial {:?}", i.serial, disk_name = super::disk_label(disk_number));
                            }
                            if same_drive && i.logical_sector_size == want {
                                got = Some(i);
                                break;
                            }
                        }
                        Err(e) => last_err = e,
                    }
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
                match got {
                    Some(i) => {
                        format_unverified.set(false);
                        if let Some(l) = vol_locks.borrow().as_ref() { l.note_hold(Some(super::offline::HoldReason::FormatChanged)); }
                        *format_changed.borrow_mut() = Some((disk_number, i.serial.clone(), probe_identify_serial.clone().unwrap_or_default(), want));
                        emit(BenchEvent::Start { index: 0, total: 1, name: format!("Drive now reports {want}-byte sectors") });
                        i
                    }
                    None => return fail(sector_wait_message(want, seen, &last_err)),
                }
            }
            None => info,
        };
        #[cfg(windows)]
        let _ = ident.set(drive_record(Some(crate::disk_identity::DriveIdent { model: info.model, revision: String::new(), bus: String::new(), serial: info.serial.clone() })));
        // Linux raw target: the disk's sysfs identity when its device number resolves, else what the device reported.
        #[cfg(target_os = "linux")]
        let _ = ident.set(match crate::manifest::linux_target_devno(&drive).and_then(|d| crate::manifest::linux_identity_from(std::path::Path::new("/sys"), Some(d))) {
            Some(id) => drive_record_sysfs(Some(id)),
            None => drive_record_raw(&info.model, &info.serial),
        });
        #[cfg(not(any(windows, target_os = "linux")))]
        let _ = ident.set(drive_record_raw(&info.model, &info.serial));
        if let Some(p) = cfg.pts.as_ref().filter(|p| p.strict) {
            let observed = crate::purge::preflight_held(disk_number, None).ok()
                .filter(|probe| probe.0.serial == cache_serial).and_then(|probe| probe.2);
            if observed != Some(p.class == crate::pts::PtsClass::Client) {
                return fail("Strict PTS stopped after purge: drive identity or cache state changed.".into());
            }
            if info.logical_sector_size == 0 || !crate::pts::check_plan(p, info.size, u64::from(info.logical_sector_size)).is_empty() {
                return fail("Strict PTS stopped after purge: sector size or capacity no longer supports the plan.".into());
            }
        }
        // CBW needs 512-byte sectors after the purge too (the purge may have changed the LBA format, or not).
        if let Some(e) = cfg.pts.as_ref().and_then(|p| crate::pts::cbw_sector_refusal(p, u64::from(info.logical_sector_size))) {
            return fail(e);
        }
        // PTS: ActiveRange is the drive's user capacity, so the whole disk (less the edge reserves) is the target.
        let requested =if cfg.pts.is_some() { info.size } else { test_bytes(cfg.size_mb) };
        pts_disk.set((info.size, u64::from(info.logical_sector_size)));
        // A PTS run on a drive it has just purged tests every LBA (ActiveRange is the whole user capacity); any other raw
        // run keeps the edge reserves that protect the partition tables.
        let raw_edge = if purge_rec.borrow().is_ok() { 0 } else { RAW_EDGE_RESERVE };
        pts_edge.set(raw_edge);
        let sz = match raw_usable_size(info.size, requested, info.sector_size, raw_edge) {
            Ok(sz) => sz,
            Err(e) => return fail(e),
        };
        // Verify checks whole 4 KiB units: a raw range for a verify run ends on a unit, so no partial unit is left unstamped.
        let sz = if cfg.verify.is_on() { sz / verify::UNIT as u64 * verify::UNIT as u64 } else { sz };
        if sz == 0 { return fail("Refused: no 4 KiB-aligned raw test range remains for verify.".into()); }
        {
            let mut m = manifest.borrow_mut();
            m.fs_type = crate::manifest::Field::Known("RAW".into());
            m.logical_sector = crate::manifest::Field::Known(info.logical_sector_size);
            m.physical_sector = crate::manifest::Field::Known(info.physical_sector_size);
        }
        if cfg.tests.iter().filter(|t| !t.is_phase_step()).any(|t| t.bs % u64::from(info.sector_size) != 0 || t.align.is_some_and(|a| a.max(512) % u64::from(info.sector_size) != 0)) {
            return fail(format!("Raw test block size and alignment must be multiples of {} bytes.", info.sector_size));
        }
        for t in cfg.tests.iter().filter(|t| !t.is_phase_step()) {
            if let Err(e) = check_request_span(t, sz, u64::from(info.sector_size)) { return fail(e); }
        }
        // Every line of a size mix is a whole number of logical sectors too (the lines are the sizes the drive is asked for).
        if let Some(bad) = cfg.tests.iter().filter_map(|t| t.size_mix.as_ref()).flatten().find(|l| l.bs % u64::from(info.sector_size) != 0) {
            return fail(format!("Raw size-mix line of {} bytes is not a multiple of the drive's {}-byte logical sector.", bad.bs, info.sector_size));
        }
        #[cfg(windows)]
        let p = PathBuf::from(format!("\\\\.\\PhysicalDrive{disk_number}"));
        #[cfg(unix)]
        let p = match sys::physical_dev_path(disk_number, serial) {
            Ok(dev_path) => dev_path,
            Err(e) => return fail(e),
        };
        // An erase or TRIM just before this run, or as its first step: the drive has to go quiet before anything is measured or filled.
        if let Some((what, left_s)) = super::idle_wait::owed_by(serial) {
            let file = sys::open_physical_sync(disk_number, false, true, false, true, serial).ok();
            let probe = super::idle_wait::Probe::new(file, raw_edge, sz, super::telemetry::log_source_for(&p).ok());
            let wait = super::idle_wait::wait(&what, super::idle_wait::Rules::new(0, left_s), probe, &stop);
            let unproven = wait.outcome.is_unproven().then(|| wait.text());
            if !keep_wait(wait) {
                return stopped();
            }
            super::idle_wait::settle_debt(serial);
            if let Some(why) = unproven.filter(|_| cfg.pts.as_ref().is_some_and(|p| p.strict)) {
                return fail(format!("Strict PTS stopped before the first write: the drive did not go quiet. {why}"));
            }
        }
        let f = TestFolder { dir: PathBuf::new(), file: PathBuf::new(), guard: None };
        let buffers_for_run = match placement_for_run(cfg.numa, cfg.large_pages, cfg.separate_buffers, topology.as_deref(), None, &pre_rows, &cfg.pattern) { Ok(b) => b, Err(e) => return fail(e) };
        let o = Opts { flush_timeout_s: cfg.flush_timeout_s, series_dir: series_dir.clone(), trace_dir: cfg.trace_dir.clone(), unbuffered: cfg.unbuffered, write_through: cfg.write_through, pattern: cfg.pattern.clone(), ident: None, physical: Some((disk_number, serial.clone())), raw_edge, volumes_checked, error_log: error_log.clone(), existing: false, affinity: cfg.affinity, affinity_start: cfg.affinity_start, affinity_list: cfg.affinity_list.clone(), topology, per_entry_stamp: cfg.per_entry_stamp, sync_q1: cfg.sync_q1, tuning: cfg.tuning, buffers: buffers_for_run };
        if let Err(e) = check_pinning(&pre_rows, &o) { return fail(e); }
        // Verify on raw: stamp the whole range [0, sz) with the prepared-fill header through a serial-checked writable open,
        // so every block a test reads carries a header the map knows. The open repeats the serial check (the gate above
        // already required the ERASE confirmation for a write run).
        if cfg.verify.is_on() {
            let fh = match sys::open_physical_sync(disk_number, true, o.unbuffered, o.write_through, false, serial) {
                Ok(fh) => fh,
                Err(e) => return fail(format!("Could not open the raw disk for the verify fill: {e}")),
            };
            let em = emit.clone();
            match fill_range(&fh, raw_edge, sz, &o, workload_seed, &stop, &traffic_total, &move |ev| em(ev), Some((run_id, cfg.verify_algo))) {
                Ok(()) => manifest.borrow_mut().contents_known_valid = crate::manifest::Field::Known(true),
                Err(e) => return if e == "stopped" { stopped() } else { fail(e) },
            }
        }
        (sz, PathBuf::new(), p, f, o)
    } else if let (Some(t), Some(c)) = (&existing, &existing_checked) {
        // No folder, no preparation, no free-space need: the file is used where it is. `TestFolder` is empty (no guard), so
        // `cleanup` has nothing to remove on any exit path, a panic included.
        let f = TestFolder { dir: PathBuf::new(), file: PathBuf::new(), guard: None };
        let buffers_for_run = match placement_for_run(cfg.numa, cfg.large_pages, cfg.separate_buffers, topology.as_deref(), Some(t.path.as_path()), &pre_rows, &cfg.pattern) { Ok(b) => b, Err(e) => return fail(e) };
        let o = Opts { flush_timeout_s: cfg.flush_timeout_s, series_dir: series_dir.clone(), trace_dir: cfg.trace_dir.clone(), unbuffered: cfg.unbuffered, write_through: cfg.write_through, pattern: cfg.pattern.clone(), ident: Some(c.ident), physical: None, raw_edge: 0, volumes_checked: false, error_log: error_log.clone(), existing: true, affinity: cfg.affinity, affinity_start: cfg.affinity_start, affinity_list: cfg.affinity_list.clone(), topology, per_entry_stamp: cfg.per_entry_stamp, sync_q1: cfg.sync_q1, tuning: cfg.tuning, buffers: buffers_for_run };
        if let Err(e) = check_pinning(&pre_rows, &o) { return fail(e); }
        (test_bytes(cfg.size_mb), PathBuf::new(), t.path.clone(), f, o)
    } else {
        let size = test_bytes(cfg.size_mb);
        match sys::free_bytes(&drive) {
            Some(f) if f < size * 2 => return fail(format!("{drive} has {} free; the test needs about twice its {} MB test file.", human(f), cfg.size_mb)),
            None => return fail(format!("Could not read the free space of {drive}.")),
            _ => {}
        }
        // A fullness sweep is checked for every level now, before the folder or the test file exists.
        if let Some(SweepPlan::Fullness { levels_pct, max_fill_gib }) = cfg.sweep.as_ref() {
            if let Some(e) = super::filler::sweep_refusal(levels_pct, *max_fill_gib, &|| sys::volume_space(&drive), size) { return fail(e); }
        }
        // A new folder for every run, created here (never one that already exists, which another program could have
        // made into a link), with its own protected access list (Administrators, SYSTEM and this user only).
        let dir: PathBuf = sys::test_dir(&drive, &format!("{}-{}", std::process::id(), now_ms()));
        if let Err(e) = sys::create_private_dir(&dir) {
            return fail(format!("Could not create the test folder {}: {e}", dir.display()));
        }
        let path = dir.join("mapio-bench.tmp");
        let mut folder = TestFolder { dir: dir.clone(), file: path.clone(), guard: None };
        match sys::DirGuard::open(&dir) {
            Ok(g) => folder.guard = Some(g),
            Err(e) => {
                folder.cleanup();
                return fail(format!("Could not use the test folder {}: {e}", dir.display()));
            }
        }
        let buffers_for_run = match placement_for_run(cfg.numa, cfg.large_pages, cfg.separate_buffers, topology.as_deref(), Some(dir.as_path()), &pre_rows, &cfg.pattern) { Ok(b) => b, Err(e) => { folder.cleanup(); return fail(e); } };
        let mut opts = Opts { flush_timeout_s: cfg.flush_timeout_s, series_dir: series_dir.clone(), trace_dir: cfg.trace_dir.clone(), unbuffered: cfg.unbuffered, write_through: cfg.write_through, pattern: cfg.pattern.clone(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: error_log.clone(), existing: false, affinity: cfg.affinity, affinity_start: cfg.affinity_start, affinity_list: cfg.affinity_list.clone(), topology, per_entry_stamp: cfg.per_entry_stamp, sync_q1: cfg.sync_q1, tuning: cfg.tuning, buffers: buffers_for_run };
        // Every test's pinning is checked before the test file is written (a refusal leaves nothing behind but the empty folder).
        if let Err(e) = check_pinning(&pre_rows, &opts) {
            folder.cleanup();
            return fail(e);
        }
        let em = emit.clone();
        let made = if run_file_unused(&cfg) {
            create_unfilled(&path, size, &opts)
        } else {
            prepare_verified(&path, size, &opts, workload_seed, &stop, &traffic_total, &move |ev| em(ev), cfg.verify.is_on().then_some((run_id, cfg.verify_algo)))
        };
        match made {
            Ok(id) => opts.ident = Some(id),
            Err(e) => {
                folder.cleanup();
                return if e == "stopped" { stopped() } else { fail(e) };
            }
        }
        if let Some(r) = &rv { if !r.wait(2, &stop) { folder.cleanup(); return stopped(); } }
        (size, dir, path, folder, opts)
    };
    // Data verification: one generation map per run, sized to the target, shared by every test of the run. It is kept in RAM
    // when it fits the configured share of the memory available now, else in a preallocated file in a new folder under MapIO's data
    // folder (never Temp, never the test volume). The folder and the file are removed when the map drops.
    let verify_map: Option<Arc<VerifyMap>> = if cfg.verify.is_on() && !opts.existing {
        let blocks = (size + RAW_EDGE_RESERVE) / verify::UNIT as u64 + 1;
        let unique = format!("{}-{}", std::process::id(), now_ms());
        let ram_pct = cfg.verify_ram_pct.unwrap_or(verify::DEFAULT_VERIFY_RAM_PCT);
        match verify::open_run_map(blocks, sys::available_physical_memory(), ram_pct, &super::profile_guard::data_dir().join("verify-maps"), &unique) {
            Ok(m) => Some(Arc::new(m)),
            Err(e) => return fail(e),
        }
    } else {
        None
    };
    let _ = dir;
    // A file on a drive that MapIO erased, trimmed or prepared a moment ago waits too.
    if !is_physical && super::idle_wait::any_owed() {
        let log = super::telemetry::log_source_for(&path).ok();
        if let Some((ser, (what, left_s))) = log.as_ref().and_then(|l| l.serial()).or_else(|| crate::drive_thermal::disk_serial(&path)).and_then(|s| super::idle_wait::owed_by(&s).map(|w| (s, w))) {
            let wait = super::idle_wait::wait(&what, super::idle_wait::Rules::new(0, left_s), file_probe(&path, size, &opts), &stop);
            if !keep_wait(wait) {
                folder.cleanup();
                return stopped();
            }
            super::idle_wait::settle_debt(&ser);
        }
    }
    if cfg.sprandom {
        let em = emit.clone();
        let op = cfg.spr_op.unwrap_or(0.15);
        let regions = cfg.spr_num_regions.unwrap_or(100);
        let cache_mb = cfg.spr_cache_mb.unwrap_or(0);
        if let Err(e) = run_sprandom_precondition(&path, size, &opts, op, regions, cache_mb, workload_seed, &stop, &traffic_total, &move |ev| em(ev)) {
            folder.cleanup();
            return if e == "stopped" { stopped() } else { fail(e) };
        }
        preconditioned.set(true);
    }
    // The start gate opens after the preparation (the test file is ready when the measured rows begin). A stop sent while
    // waiting ends the run without starting it. Once started, a watch thread turns a stop signal into the run's stop flag.
    let _stop_watch = match start_gate {
        Some(g) => {
            // A raw target already waited at its gate, before it held anything (see `gate_precedes_hold`).
            if !gate_precedes_hold(is_physical) {
                match g.wait_start(&stop, Duration::from_millis(50)) {
                    control::Waited::Started => {}
                    control::Waited::Stopped => {
                        folder.cleanup();
                        return stopped();
                    }
                    control::Waited::TimedOut => {
                        folder.cleanup();
                        return fail(gate_timeout_message(&g));
                    }
                }
            }
            Some(StopWatch::start(g, stop.clone()))
        }
        None => None,
    };
    if let Some(plan) = cfg.pts.clone() {
        let (disk_cap, raw_sector) = pts_disk.get();
        // File targets: the volume's sector size (unbuffered I/O must be aligned to it), as the manifest read it.
        let sector = if is_physical { raw_sector } else {
            match manifest.borrow().logical_sector { crate::manifest::Field::Known(v) => u64::from(v), _ => 0 }
        };
        let user_capacity = if is_physical { disk_cap } else { size };
        let mut deviations: Vec<String> = Vec::new();
        if !is_physical {
            deviations.push("target is a test file, not the drive: ActiveRange must be the device's LBA range (user capacity)".into());
        }
        let purge = purge_rec.borrow().clone();
        if let Err(why) = &purge {
            deviations.push(format!("the drive was not purged before the test ({why})"));
        }
        let want_wce = plan.class == crate::pts::PtsClass::Client;
        match (is_physical, pts_vwc.get()) {
            (true, Some(on)) if on == want_wce => {}
            (true, Some(on)) => deviations.push(format!("volatile write cache was {} (could not be changed); {} needs it {}", if on { "enabled" } else { "disabled" }, if want_wce { "PTS-C" } else { "PTS-E" }, if want_wce { "enabled" } else { "disabled" })),
            _ => deviations.push("volatile write cache state was not read or set (PTS-E needs it disabled, PTS-C enabled)".into()),
        }
        deviations.extend(idle_waits.borrow().iter().filter(|w| w.outcome.is_unproven()).map(|w| w.text()));
        if cfg.dev_skip_quiet_gate {
            deviations.push("the CPU and disk quiet gate was skipped (development run); background load can disturb latency".into());
        }
        if is_physical && pts_edge.get() > 0 {
            deviations.push(format!("ActiveRange leaves out {} bytes at each end of the disk (MapIO's raw edge reserve; the drive was not purged)", pts_edge.get()));
        }
        if cfg.pattern != "random" {
            deviations.push(format!("data pattern is '{}'; the standard requires random", cfg.pattern));
        }
        if let Some(note) = pts_write_through_note(cfg.write_through) { deviations.push(note); }
        // The quiet check between WIPC and the test (CPU and disk gate, the same one as before the run). It warns, never refuses;
        // each failed verdict is named in the report's deviations, after the run has measured what it measured.
        let quiet_notes: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());
        let step_no = std::cell::Cell::new(0usize);
        let expected = crate::pts::expected_steps(&plan, if sector > 0 { sector } else { 512 }, size);
        let result = crate::pts::execute(&plan, user_capacity, size, if sector > 0 { sector } else { 512 }, |step| {
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            // An idle wait is no I/O: it sleeps, and records no TestResult (HIR, clause 11).
            if let crate::pts::Step::Idle { label, secs } = &step {
                let i = step_no.replace(step_no.get() + 1);
                emit(BenchEvent::Start { index: i, total: expected.max(i + 1), name: label.clone() });
                pts_idle_wait(*secs, &stop)?;
                return Ok(TestResult::default());
            }
            let after_wipc = matches!(step, crate::pts::Step::Wipc(_));
            let (spec, label) = match step {
                crate::pts::Step::Wipc(s) => (s, s.name.clone()),
                crate::pts::Step::Cell { round, spec } => (spec, format!("Round {round}: {}", spec.name)),
                crate::pts::Step::Confidence(s) => (s, s.name.clone()),
                crate::pts::Step::WsatMinute { minute, spec } => (spec, format!("Minute {minute}: {}", spec.name)),
                crate::pts::Step::Timed { label, spec } => (spec, label),
                crate::pts::Step::DisableSweepCache => {
                    let disk_number = pts_health_disk.get().ok_or("DIRTH needs the original physical target")?;
                    if !plan.strict || plan.test != crate::pts::PtsTest::Dirth || plan.class != crate::pts::PtsClass::Client
                        || pts_vwc.get() != Some(true) || vol_locks.borrow().is_none() || purge.is_err() {
                        return Err("DIRTH cache change refused outside a confirmed strict Client run".into());
                    }
                    crate::purge::identity_gate(disk_number, &cache_serial)?;
                    _vwc_restore.get_or_insert_with(|| crate::purge::VwcRestore { disk_number, original: true, identify_serial: cache_serial.clone() });
                    if crate::purge::set_vwc(disk_number, false)? { return Err("DIRTH cache still enabled at sweep start".into()); }
                    return Ok(TestResult::default());
                }
                crate::pts::Step::Idle { .. } => return Err("internal: idle step reached the I/O path".into()),
            };
            let i = step_no.replace(step_no.get() + 1);
            emit(BenchEvent::Start { index: i, total: expected.max(i + 1), name: label.clone() });
            let em = emit.clone();
            let mut res = run_test(&path, size, cfg.secs, spec, &opts, mix_seed(workload_seed, i as u64, 0), &stop, &traffic_total, None, |t, bps, iops| em(BenchEvent::Tick { index: i, t, bps, iops }))?;
            res.name = label;
            checkpoint(&|j| j.row(i, res.clone()))?;
            // The quiet check runs once WIPC has written its bytes and before the test's first step (the caller's next step).
            if after_wipc && !(cfg.dev_skip_quiet_gate || skip_quiet_for_test) {
                match quiet_gate_run(&drive, phys_disk_no, &stop, &cfg.quiet_gate) {
                    Ok(QuietVerdict::Quiet(_)) => {}
                    Ok(QuietVerdict::NotQuiet(why)) => quiet_notes.borrow_mut().push(format!("quiet check between WIPC and the test failed; the test ran anyway (warned, not refused): {why}")),
                    Ok(QuietVerdict::Unchecked(why)) => quiet_notes.borrow_mut().push(format!("quiet check between WIPC and the test could not be made; the test ran anyway: {why}")),
                    Err(e) if e == "stopped" => return Err("stopped".into()),
                    Err(e) => quiet_notes.borrow_mut().push(format!("quiet check between WIPC and the test did not run ({e}); the test ran anyway")),
                }
            }
            if let Some(t) = pts_health_disk.get().and_then(crate::purge::health).map(|h| h.temperature_c) {
                step_temps.borrow_mut().push((res.name.clone(), t));
            }
            emit(BenchEvent::Result { index: i, result: res.clone() });
            progress.lock().unwrap_or_else(|e| e.into_inner()).push(res.clone());
            Ok(res)
        });
        match result {
            Ok(mut rep) => {
                rep.purge = purge.ok();
                rep.write_cache_enabled = pts_vwc.get();
                rep.unbuffered = Some(cfg.unbuffered);
                rep.write_through = Some(cfg.write_through);
                rep.health_before = pts_health_before.borrow().clone();
                rep.health_after = pts_health_disk.get().and_then(crate::purge::health);
                rep.step_temps_c = step_temps.borrow().clone();
                if let (Some(a), Some(b)) = (&rep.health_before, &rep.health_after) {
                    if b.media_errors > a.media_errors { rep.deviations.push(format!("media errors rose during the run ({} -> {})", a.media_errors, b.media_errors)); }
                    if b.thermal_throttle_events[0] > a.thermal_throttle_events[0] || b.thermal_throttle_events[1] > a.thermal_throttle_events[1] {
                        rep.deviations.push("the drive throttled for temperature during the run".into());
                    }
                }
                rep.deviations.splice(0..0, deviations);
                rep.deviations.extend(quiet_notes.borrow().iter().cloned());
                rep.compliant = rep.deviations.is_empty();
                *pts_report.borrow_mut() = Some(rep);
            }
            Err(e) => {
                folder.cleanup();
                return if e == "stopped" { stopped() } else { fail(e) };
            }
        }
        folder.cleanup();
        finish_journal(super::DurableOutcome::Complete, None);
        let error = journal_fault.borrow().clone();
        if let Some(e) = error { return emit(BenchEvent::Failed { run: snapshot("failed", Some(&e)), error: e }); }
        let run = snapshot("completed", None);
        return emit(BenchEvent::Done { run });
    }
    let mut rows: Vec<TestSpec> = cfg.tests.clone();
    let mut row_sweep: Option<SweepRecord> = None;
    if let Some(d) = sweep_driver.as_mut() {
        match d.first() {
            SweepStep::Row(t, rec) => {
                if let Some(e) = row_refusal(&t, &cfg, is_physical) { folder.cleanup(); return fail(e); }
                rows = vec![t];
                row_sweep = Some(rec);
            }
            SweepStep::Done(msg) => { folder.cleanup(); return fail(format!("Refused: sweep: {msg}.")); }
        }
    }
    #[cfg(target_os = "linux")]
    if !is_physical {
        if let Some(c) = crate::linux_smart::controller_for_path(&path) {
            *smart_before.borrow_mut() = crate::linux_smart::snapshot(&c, now_ms());
            *smart_ctrl.borrow_mut() = Some(c);
        }
    }
    #[cfg(windows)]
    if !is_physical {
        if let Some(n) = phys_disk_no.or_else(|| crate::disk_identity::physical_disk_for_letter(&drive_letter_root(&drive))) {
            *smart_before.borrow_mut() = crate::win_smart::snapshot(n, now_ms());
            if smart_before.borrow().is_some() {
                smart_disk.set(Some(n));
            }
        }
    }
    // A file target's unbuffered rows must fit the volume's logical sector (the raw path checks the disk's own, above).
    // Every row the run can reach (a sweep's planned rows included) is checked; a drive map run skips its too-small cells with
    // their reasons instead (`sector_partition`, in the burst plan below).
    // A run with `skip_sub_sector_rows` (ATTO's 512 B to 8 MiB, Tom's 512 B to 1 MiB block sweep) drops the sizes the volume's
    // sector cannot take unbuffered and names them, like the drive map.
    if !is_physical && opts.unbuffered && super::method::skips_sub_sector_rows(&cfg) {
        let sector = match manifest.borrow().logical_sector { crate::manifest::Field::Known(v) => Some(u64::from(v)), _ => None };
        let (kept, skipped) = super::method::sector_fit_rows(std::mem::take(&mut rows), sector);
        if kept.is_empty() {
            folder.cleanup();
            return fail(format!("Refused: no row of this run fits the volume's logical sector: {}", skipped.join("; ")));
        }
        rows = kept;
        skipped_cells.replace(skipped);
    }
    if !is_physical && cfg.method.as_deref() != Some(super::method::DRIVE_MAP_ID) && !super::method::skips_sub_sector_rows(&cfg) {
        let sector = match manifest.borrow().logical_sector { crate::manifest::Field::Known(v) => Some(u64::from(v)), _ => None };
        if let Some(e) = unbuffered_file_sector_refusal(&pre_run_rows(&cfg), sector, opts.unbuffered) {
            folder.cleanup();
            return fail(e);
        }
    }
    // The run's own settings, with the burst plan's passes and gap once it is made (`cfg` stays borrowed by the closures).
    let mut run_cfg = cfg.clone();
    if !cfg.burst_protocol {
        // The settle cap and the plan are the burst planner's keys; a plain run never carries them.
        super::burst_protocol::clear_planner_keys(&mut rows);
    }
    if cfg.burst_protocol {
        // The drive's logical sector from the manifest (raw targets set it above; a file target's volume sector is read at start).
        let logical_sector = match manifest.borrow().logical_sector { crate::manifest::Field::Known(v) => Some(u64::from(v)), _ => None };
        match burst_plan_rows(&mut rows, &cfg, size, logical_sector, is_physical) {
            Ok((passes, gap, skipped)) => {
                run_cfg.repeat = passes;
                run_cfg.gap_ms = gap;
                burst_plan.set(Some((passes, gap)));
                // Added to the sector skips made above (a skip_sub_sector_rows run with the burst protocol), never replacing them.
                skipped_cells.borrow_mut().extend(skipped);
            }
            Err(e) => {
                folder.cleanup();
                return fail(e);
            }
        }
    }
    // Burst protocol: the conditions the run starts under (volume fill, whole-disk size), saved on every burst row so a cliff is
    // never shown without them. Read-only reads; anything not read stays None ("not recorded").
    let burst_state: Option<super::result::BurstRunState> = cfg.burst_protocol.then(|| {
        let (total, free) = if is_physical { (None, None) } else { sys::volume_space(&drive).map_or((None, None), |(t, f)| (Some(t), Some(f))) };
        super::run_state::build_run_state(&super::run_state::RunStateInputs {
            volume_total_bytes: total,
            volume_free_bytes: free,
            disk_bytes: burst_capacity(if is_physical { size } else { 0 }, None, file_disk_bytes.get()),
            // Whether this run TRIMs: a trim step, a row trim or trim-mix share, or trim-and-settle.
            trim_ran: Some(cfg.tests.iter().any(|t| t.step_kind.as_deref() == Some("trim") || t.trim_pct.unwrap_or(0) > 0 || t.trim_mix_pct.unwrap_or(0) > 0 || t.trim_and_settle_s.is_some())),
            ..Default::default()
        })
    });
    // Fullness sweep: the levels were all planned before the test file was made (`sweep_refusal`); the filler re-plans each
    // level from the volume's reading when it runs.
    let mut filler: Option<super::filler::Filler> = None;
    if let (false, Some(SweepPlan::Fullness { max_fill_gib, .. })) = (is_physical, cfg.sweep.as_ref()) {
        let Some((cap, _)) = sys::volume_space(&drive) else {
            folder.cleanup();
            return fail("Refused: the volume's free space could not be read, so the fullness levels cannot be checked.".into());
        };
        filler = Some(super::filler::Filler::new(&dir, super::filler::budget_bytes(*max_fill_gib), super::filler::free_margin(cap), cfg.seed.unwrap_or(0x5EED)));
    }
    // Burst protocol, across rows: a cache cliff makes the next write pass wait for a recovery idle first (`cliff_pending`), and each
    // row shape's last clean settled write rate is what a later ramp is judged `not_recovered` against.
    let cliff_pending = std::cell::Cell::new(false);
    let last_settled: std::cell::RefCell<std::collections::HashMap<(u64, u32, u32, bool), f64>> = std::cell::RefCell::new(std::collections::HashMap::new());
    let mut i = 0usize;
    while i < rows.len() {
        let mut spec = rows[i].clone();
        let total = rows.len();
        if stop.load(Ordering::Relaxed) {
            folder.cleanup();
            return stopped();
        }
        if let (Some(fl), Some(pct)) = (filler.as_mut(), row_sweep.as_ref().filter(|r| r.axis == "fullness_pct").map(|r| r.value)) {
            // The level is brought about before the row's first I/O; a refusal or a write error ends the run (no row may
            // report a level that was not reached), and the row records the level read back, not the one asked for.
            let drive_ref = drive.clone();
            match fl.fill_to(pct as u32, &move || sys::volume_space(&drive_ref), &stop) {
                Ok(out) => {
                    if let Some(r) = row_sweep.as_mut() { r.achieved_permille = Some((out.achieved_pct * 10.0).round() as u32); }
                    // The row's name states the level the volume held, not the one the sweep asked for.
                    if (out.achieved_pct - f64::from(out.requested_pct)).abs() >= 1.0 {
                        spec.name = format!("{} [volume at {:.1}%, {}% asked]", spec.name, out.achieved_pct, out.requested_pct);
                    }
                }
                Err(e) if e == "stopped" => { folder.cleanup(); return stopped(); }
                Err(e) => { folder.cleanup(); return fail(e); }
            }
        }
        // Only a workload row waits here. An idle step waits in its own branch below, and a SPRandom or TRIM step never carries
        // `delay_s` (refused in the prepass), so no phase step waits before its lock or its own branch.
        if let Some(wait_s) = spec.delay_s.filter(|_| spec.is_workload()) {
            if wait_s > 0 {
                let t0 = Instant::now();
                let mut last_rem = u64::MAX;
                while t0.elapsed() < Duration::from_secs(wait_s) {
                    if stop.load(Ordering::Relaxed) {
                        folder.cleanup();
                        return stopped();
                    }
                    let rem = wait_s.saturating_sub(t0.elapsed().as_secs());
                    if rem != last_rem {
                        emit(BenchEvent::Idle { index: i, total, name: spec.name.clone(), remaining_s: rem, total_s: wait_s });
                        last_rem = rem;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
        if let Some(r) = &rv { if !r.wait(100 + i as u64, &stop) { folder.cleanup(); return stopped(); } }
        status_row.set((i, total));
        emit(BenchEvent::Start { index: i, total, name: spec.name.clone() });
        // Phase steps run here, in row order, and produce no measured result: no pass, no latency, no result row. Each one
        // leaves a record in the run (`phase_steps`); when drive telemetry is on, one sampler runs through the step.
        if spec.is_phase_step() {
            let step_start = now_ms();
            let step_seed = spec.is_sprandom().then(|| cfg.seed.unwrap_or(0).wrapping_add((i as u64 + 1).wrapping_mul(0x9E37_79B9)));
            // Journaled before the step runs: a start with no end is recovered as "interrupted".
            let started = super::result::PhaseStepRecord { index: i, kind: spec.kind().to_string(), name: spec.name.clone(), params: phase_params(&spec), seed: step_seed, start_ms: step_start, outcome: "started".into(), ..Default::default() };
            if let Err(e) = checkpoint(&|j| j.phase_started(started.clone())) {
                folder.cleanup();
                return fail(phase_journal_refusal(&spec, Some(&e)).unwrap_or(e));
            }
            let written_before = traffic_total.lock().map(|t| t.written).unwrap_or(0);
            let step_tel = tel_dir.as_ref().map(|d| super::telemetry::start(&path, opts.physical.as_ref().map(|(_, s)| s.clone()), d, super::telemetry::series_name(run_tag, i, 0), Arc::new(|_: &super::telemetry::Sample| {})));
            let mut trim_answer: Option<String> = None;
            let outcome: Result<(), String> = if spec.is_idle_step() {
                let wait_s = spec.delay_s.unwrap_or(0);
                let t0 = Instant::now();
                let mut last_rem = u64::MAX;
                let mut waited: Result<(), String> = Ok(());
                while t0.elapsed() < Duration::from_secs(wait_s) {
                    if stop.load(Ordering::Relaxed) { waited = Err("stopped".into()); break; }
                    let rem = wait_s.saturating_sub(t0.elapsed().as_secs());
                    if rem != last_rem {
                        emit(BenchEvent::Idle { index: i, total, name: spec.name.clone(), remaining_s: rem, total_s: wait_s });
                        last_rem = rem;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                waited
            } else if spec.is_sprandom() {
                emit(BenchEvent::RowPhase { index: i, phase: "precondition".into() });
                let op = spec.spr_op.unwrap_or(0.15);
                let regions = spec.spr_num_regions.unwrap_or(100);
                let cache_mb = spec.spr_cache_mb.unwrap_or(0);
                // A raw target's identity and write gate are read again before this step's first write, as a row does.
                let gate = match opts.physical.as_ref() {
                    Some((disk_no, exp_ser)) => sys::physical_info(*disk_no).and_then(|info| recheck_raw_gate(&info, true, exp_ser)),
                    None => Ok(()),
                };
                gate.and_then(|()| run_sprandom_precondition(&path, size, &opts, op, regions, cache_mb, step_seed.unwrap_or(0), &stop, &traffic_total, &|ev| emit(ev)))
                    .map(|()| preconditioned.set(true))
            } else if spec.is_trim_step() {
                emit(BenchEvent::RowPhase { index: i, phase: "trim".into() });
                super::trim_prealloc::trim_share(&path, size, spec.trim_pct.unwrap_or(0), &opts, cfg.verify.is_on()).and_then(|rec| {
                    trim_answer = Some(super::trim_prealloc::trim_os_answer(&rec));
                    if rec.bytes_requested == 0 || rows[i + 1..].is_empty() {
                        return Ok(()); // nothing was trimmed, or nothing follows
                    }
                    let wait = super::idle_wait::wait("TRIM", super::idle_wait::Rules::new(0, 0), file_probe(&path, size, &opts), &stop);
                    if keep_wait(wait) { Ok(()) } else { Err("stopped".into()) }
                })
            } else {
                Err(format!("unknown step kind \"{}\"", spec.kind()))
            };
            let step_series = step_tel.map(|r| r.finish()).and_then(|t| t.file);
            if let Some(f) = &step_series { tel_files.borrow_mut().push(f.clone()); }
            let written_after = traffic_total.lock().map(|t| t.written).unwrap_or(0);
            let status = match &outcome {
                Ok(()) => "completed".to_string(),
                Err(e) if e == "stopped" => "stopped".to_string(),
                Err(e) => format!("failed: {e}"),
            };
            let phase_record = super::result::PhaseStepRecord {
                index: i,
                kind: spec.kind().to_string(),
                name: spec.name.clone(),
                params: phase_params(&spec),
                seed: step_seed,
                start_ms: step_start,
                end_ms: now_ms(),
                bytes_written: written_after.saturating_sub(written_before),
                trim_answer,
                telemetry_series: step_series,
                outcome: status,
            };
            // Journaled as the step ends, so an interrupted run keeps its phase evidence (run_journal `Record::Phase`).
            let saved = checkpoint(&|j| j.phase(phase_record.clone()));
            phase_log.borrow_mut().push(phase_record);
            if let Err(e) = saved { folder.cleanup(); return fail(e); }
            match outcome {
                Ok(()) => {}
                Err(e) if e == "stopped" => { folder.cleanup(); return stopped(); }
                Err(e) => { folder.cleanup(); return fail(format!("{}: {e}", spec.name)); }
            }
            i += 1;
            continue;
        }
        let picked_entry = match &picked { Ok(entry) => *entry, Err(e) => { folder.cleanup(); return fail(e.clone()); } };
        if let super::engines::Kind::External { tool, fio_engine } = picked_entry.kind {
            let program = match super::engines::program_for(&cfg, tool, super::engines::current_os(), &std::env::var("PATH").unwrap_or_default()) {
                Ok(program) => program,
                Err(e) => { folder.cleanup(); return fail(format!("{}: {e}", spec.name)); }
            };
            let plan = pass_plan(&run_cfg, &spec);
            let secs = spec.secs.unwrap_or(cfg.secs).max(1);
            let ramp = spec.ramp.unwrap_or(0);
            let mut passes = Vec::new();
            let thermal_start = crate::drive_thermal::row_snapshot(&path, None, true);
            for k in 0..plan.passes {
                if stop.load(Ordering::Relaxed) { folder.cleanup(); return stopped(); }
                emit(BenchEvent::Pass { index: i, pass: k + 1, passes: plan.passes, warmup: false, secs });
                emit(BenchEvent::RowPhase { index: i, phase: "measure".into() });
                let row = super::external::Row { tool, fio_engine, engine_name: picked_entry.name, program: &program, file: &path, scratch: &dir, spec: &spec, size, secs, ramp, write_through: cfg.write_through };
                let mut report_progress = |elapsed_s| emit(BenchEvent::ExternalProgress { index: i, elapsed_s });
                match super::external::run_row(&row, &stop, traffic_total.as_ref(), &mut report_progress) {
                    Ok(result) => {
                        if let Err(e) = checkpoint(&|j| j.pass(i, k + 1, false, result.clone())) { folder.cleanup(); return fail(e); }
                        passes.push(result)
                    },
                    Err(e) if e == "stopped" => { folder.cleanup(); return stopped(); }
                    Err(e) => { folder.cleanup(); return fail(format!("{}: {e}", spec.name)); }
                }
                if k + 1 < plan.passes { pause(plan.pass_gap_ms, &stop); }
            }
            emit(BenchEvent::RowPhase { index: i, phase: "judge".into() });
            let mut result = combine_external_passes(passes, plan.passes, cfg.headline_policy);
            apply_thermal(&mut result, thermal_start, crate::drive_thermal::row_snapshot(&path, None, true));
            if not_quiet.get() {
                result.flags.push(FLAG_DRIVE_NOT_QUIET.to_string());
            }
            if let Err(e) = checkpoint(&|j| j.row(i, result.clone())) { folder.cleanup(); return fail(e); }
            emit(BenchEvent::Result { index: i, result: result.clone() });
            progress.lock().unwrap_or_else(|e| e.into_inner()).push(result);
            if !next_row_has_delay(&rows, i) { pause(gaps(&run_cfg).between_tests, &stop); }
            i += 1;
            continue;
        }
        // Every pass gets its own offset seed: fresh from the clock, or derived from the fixed seed, the test number
        // and the pass number (the same on every rerun).
        let pass_no = std::cell::Cell::new(0u64);
        let plan = pass_plan(&run_cfg, &spec);
                // A row that trims in the mix and reads keeps one trimmed-block map for all its passes (and a retest): the holes
        // of one pass are still there in the next. The size was checked in the pre-pass (`trim_map_refusal`).
        let row_map = if super::trim_map::needs_map(&spec) {
            match super::trim_map::TrimMap::new(size, super::trim_map::map_unit(&spec)) {
                Ok(m) => Some(Arc::new(m)),
                Err(e) => {
                    folder.cleanup();
                    return fail(format!("Refused: {}: {e}.", spec.name));
                }
            }
        } else {
            None
        };
        // Decided over the list the loop walks (`rows`), for every read row, not only a trim-mix row.
        let earlier_trims = super::trim_map::flags_earlier_trims(&rows, i);
        // RC-1 window: the start snapshot is taken before the first measured pass of each attempt, so a
        // discarded warm-up and the gap after it are outside; the end snapshot is taken after the attempt's last pass.
        let attempt_pass = std::cell::Cell::new(0u64);
        let thermal_start: std::cell::RefCell<Option<crate::drive_thermal::ThermalSnapshot>> = std::cell::RefCell::new(None);
        // one telemetry recorder per attempt (a retest's counted row carries its own series). It spans the
        // attempt's warm-up, passes and the pauses between them; samples carry wall-clock times to cut the window.
        let tel_start: Option<Box<dyn FnMut(u32) -> super::telemetry::Recorder + '_>> = tel_dir.as_ref().map(|d| {
            let em = emit.clone();
            let expect = opts.physical.as_ref().map(|(_, s)| s.clone());
            let target = path.clone();
            Box::new(move |attempt: u32| {
                let em = em.clone();
                let live: Arc<dyn Fn(&super::telemetry::Sample) + Send + Sync> = Arc::new(move |s: &super::telemetry::Sample| em(BenchEvent::Telemetry { index: i, sample: s.clone() }));
                super::telemetry::start(&target, expect.clone(), d, super::telemetry::series_name(run_tag, i, attempt), live)
            }) as Box<dyn FnMut(u32) -> super::telemetry::Recorder + '_>
        });
        let row_tel = std::cell::RefCell::new(super::telemetry::Attempts::new(tel_start));
        let keep_tel = |t: super::telemetry::Telemetry| -> super::telemetry::Telemetry {
            if let Some(f) = &t.file {
                tel_files.borrow_mut().push(f.clone());
            }
            t
        };
        let single = |s: &TestSpec| {
            // The full snapshot (log, Identify thresholds, link) goes before the attempt's first pass; with a warm-up,
            // the measured start is one log 02h read merged with it, so the zero-gap warm-up layout stays near zero.
            let k_att = attempt_pass.replace(attempt_pass.get() + 1);
            let expect = opts.physical.as_ref().map(|(_, s)| s.as_str());
            thermal_window_step(k_att, plan.warmup, &mut thermal_start.borrow_mut(), || crate::drive_thermal::row_snapshot(&path, expect, true), || crate::drive_thermal::row_snapshot(&path, expect, false));
            if k_att == 0 {
                if let Some(t) = row_tel.borrow_mut().begin() {
                    keep_tel(t);
                }
            }
            let em = emit.clone();
            let k = pass_no.replace(pass_no.get() + 1);
            let warmup = plan.warmup && k == 0;
            em(BenchEvent::Pass { index: i, pass: k as u32 + 1, passes: plan.passes + plan.warmup as u32, warmup, secs: s.secs.unwrap_or(cfg.secs) });
            em(BenchEvent::RowPhase { index: i, phase: if warmup { "warmup" } else { "measure" }.into() });
            let run_seed = mix_seed(workload_seed, i as u64, k);
            // Burst protocol: after a cache cliff the run idles before the next write pass (the cache needs time to come back;
            // a stop ends the wait), and that pass is given the earlier settled rate of its shape to be judged `not_recovered`.
            let mut s_run = s.clone();
            let is_burst_write = s.burst_plan.is_some() && s.read_pct < 100;
            let shape = (s.bs, s.qd, s.threads, s.seq);
            if is_burst_write && cliff_pending.replace(false) {
                let wait_ms = s.burst_settings.as_ref().map_or(super::burst_protocol::DEFAULT_CLIFF_RECOVERY_GAP_MS, |b| b.cliff_recovery_gap_ms);
                let t0 = Instant::now();
                let mut last_rem = u64::MAX;
                while t0.elapsed() < Duration::from_millis(wait_ms) {
                    if stop.load(Ordering::Relaxed) {
                        return Err("stopped".into());
                    }
                    let rem = (wait_ms / 1000).saturating_sub(t0.elapsed().as_secs());
                    if rem != last_rem {
                        em(BenchEvent::Idle { index: i, total, name: format!("{} (recovery after a cache cliff)", s.name), remaining_s: rem, total_s: wait_ms / 1000 });
                        last_rem = rem;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                s_run.recovery_ref_bps = last_settled.borrow().get(&shape).copied();
            }
            let s = &s_run;
            // The start read, the test, the end read: `drive_temp::around` is the one place that brackets a pass.
            let vctx = cfg.verify.is_on().then(|| Arc::new(VerifyCtx::with_algo(cfg.verify, cfg.verify_algo, if opts.existing { None } else { Some(run_id) }, verify_map.clone())));
            let (temp_start, mut res, temp_end) = crate::drive_temp::around(&path, crate::drive_temp::temp_c, || {
                run_test_with_map(&path, size, cfg.secs, s, &opts, run_seed, &stop, &traffic_total, vctx.clone(), row_map.clone(), |t, bps, iops| em(BenchEvent::Tick { index: i, t, bps, iops }))
            })?;
            if let Some(b) = res.burst_run.as_ref().filter(|_| is_burst_write) {
                if b.actual.cache_cliff.is_some() {
                    cliff_pending.set(true);
                } else if !b.actual.not_recovered {
                    if let Some(rate) = b.actual.settled_bytes_per_sec {
                        last_settled.borrow_mut().insert(shape, rate);
                    }
                }
            }
            checkpoint(&|j| j.pass(i, k as u32 + 1, warmup, res.clone()))?;
            if cfg.verify == verify::VerifyMode::WriteThenVerify && s.read_pct == 0 {
                // The sweep reads every block of the active range back after the row's writes (the sequential read covers
                // each slot once). It is timed apart and kept out of the row's throughput and latency.
                // No cap: min_bytes is the length. The sweep ends when every written block has been read back and the
                // run's seconds have passed; a drive that stops answering is ended by Stop, not by a timer.
                let (_, _, slots_n) = active_range(size, s.bs, s.offset_mb, s.range_mb, s.align);
                let sweep = TestSpec { name: format!("{} (verify sweep)", s.name), bs: s.bs, qd: s.qd, threads: s.threads, seq: true, read_pct: 100, offset_mb: s.offset_mb, range_mb: s.range_mb, align: s.align, min_bytes: Some(slots_n * s.bs), cap: None, ..Default::default() };
                let sweep_ctx = Arc::new(VerifyCtx::with_algo(cfg.verify, cfg.verify_algo, if opts.existing { None } else { Some(run_id) }, verify_map.clone()));
                let t0 = Instant::now();
                let back = run_test(&path, size, cfg.secs, &sweep, &opts, run_seed, &stop, &traffic_total, Some(sweep_ctx), |_, _, _| {})?;
                res.verify = back.verify.map(|mut v| {
                    v.sweep_ms = t0.elapsed().as_millis() as u64;
                    v
                });
            }
            res.temp_c_start = temp_start;
            res.temp_c_end = temp_end;
            if let Some(p) = res.phases.as_mut() { crate::phases::add_temperature_note(p, res.temp_c_start, res.temp_c_end); }
            Ok(res)
        };
        // Passes: an optional discarded warm-up, then the measured passes; the best one is the result (`pass_mbps`
        // keeps every pass's speed; with a warm-up, `pass_detail` keeps each pass whole). A stop is checked before
        // every pass and during every gap. Self-check: a stalled test is measured once more and both rows are kept
        // (`needs_retest` says which passes count).
        let is_stopped = || stop.load(Ordering::Relaxed);
        let r = try_with_retest(
            || run_passes(plan, || single(&spec), |ms| pause(ms, &stop), is_stopped),
            |first| !cfg.no_retest && needs_retest(&spec, first, plan.warmup),
            is_stopped,
            |mut res| {
                res.sweep = row_sweep.clone();
                if res.burst_run.is_some() {
                    // The run's start state, with this row's drive temperatures where the drive reports them.
                    res.burst_run_state = burst_state.clone().map(|mut s| {
                        s.temp_c_start = res.temp_c_start;
                        s.temp_c_end = res.temp_c_end;
                        s
                    });
                }
                apply_headline_policy(&mut res, cfg.headline_policy);
                let thermal_end = crate::drive_thermal::row_snapshot(&path, opts.physical.as_ref().map(|(_, s)| s.as_str()), true);
                apply_thermal(&mut res, thermal_start.borrow_mut().take().unwrap_or_default(), thermal_end);
                res.telemetry = row_tel.borrow_mut().end().map(keep_tel);
                attempt_pass.set(0);
                if earlier_trims {
                    // Holes left by earlier rows (or a TRIM step) are not in this row's map: its count of reads of trimmed blocks
                    // may be low, and a row with no map cannot say which of its reads were of trimmed blocks at all.
                    if let Some(m) = res.trim_mix.as_mut() {
                        m.earlier_rows_trimmed = true;
                    }
                    res.flags.push(FLAG_EARLIER_TRIMS_UNTRACKED.to_string());
                    res.flags.sort();
                    res.flags.dedup();
                }
                if not_quiet.get() {
                    res.flags.push(FLAG_DRIVE_NOT_QUIET.to_string());
                    res.flags.sort();
                    res.flags.dedup();
                }
                if preconditioned.get() && spec.read_pct > 0 {
                    // The file was rewritten by the preconditioning pass before this read: its contents are not what was there.
                    res.flags.push(FLAG_PRECONDITIONED.to_string());
                    res.flags.sort();
                    res.flags.dedup();
                }
                if let (Some(t), Some(c)) = (&existing, &existing_checked) {
                    res.flags.extend(existing::flags_for(t, c));
                    if existing::changed_since(&t.path, c) {
                        res.flags.push(FLAG_EXISTING_CHANGED.to_string());
                    }
                    res.flags.sort();
                    res.flags.dedup();
                }
                // Per-second drive temperature, the same on both systems: the row's own telemetry samples (setting
                // `drive_telemetry`), never a separate poll. Linux used to read hwmon (one NVMe Get Log Page per second) on every
                // row, a device command Windows and the other tools did not send.
                res.v3.thermals = super::telemetry::thermal_series(res.telemetry.as_ref(), res.start_ms, res.end_ms);
                if checkpoint(&|j| j.row(i, res.clone())).is_err() { return; }
                emit(BenchEvent::Result { index: i, result: res.clone() });
                progress.lock().unwrap_or_else(|e| e.into_inner()).push(res);
            },
        );
        if let Some(t) = row_tel.borrow_mut().end() {
            keep_tel(t); // a stopped or failed attempt: no row, but its series file is named in the run
        }
        let checkpoint_error = journal_fault.borrow().clone();
        if let Some(e) = checkpoint_error { folder.cleanup(); return fail(e); }
        if let Err(e) = r {
            folder.cleanup();
            return if e == "stopped" { stopped() } else { fail(e) };
        }
        // A burst row that ended below its floor is kept with its floor_not_reached flag and the run goes on; the run is marked
        // partial when it ends (`burst_partial_rows`). The write budget still caps every later row.
        // A stop during this row kept its measured part (flagged stopped_partial); the run ends here as Stopped with it.
        if stop.load(Ordering::Relaxed) {
            folder.cleanup();
            return stopped();
        }
        if let Some(d) = sweep_driver.as_mut() {
            // The kept result of this row (a retest, when one ran, is the last one) decides the next row.
            let kept = progress.lock().unwrap_or_else(|e| e.into_inner()).last().cloned();
            if let Some(last) = kept {
                match d.after(&last) {
                    SweepStep::Row(t, rec) => {
                        if let Some(e) = row_refusal(&t, &cfg, is_physical) { folder.cleanup(); return fail(e); }
                        rows.push(t);
                        row_sweep = Some(rec);
                    }
                    SweepStep::Done(msg) => {
                        let mut kept_rows = progress.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(rec) = kept_rows.last_mut().and_then(|r| r.sweep.as_mut()) { rec.outcome = Some(msg); }
                    }
                }
            }
        }
        if !next_row_has_delay(&rows, i) {
            pause(g.between_tests, &stop);
        }
        i += 1;
    }
    folder.cleanup();
    let floor_missed = !burst_partial_rows(cfg.burst_protocol, &progress.lock().unwrap_or_else(|e| e.into_inner())).is_empty();
    finish_journal(if floor_missed { super::DurableOutcome::Partial } else { super::DurableOutcome::Complete }, None);
    let error = journal_fault.borrow().clone();
    if let Some(e) = error { return emit(BenchEvent::Failed { run: snapshot("failed", Some(&e)), error: e }); }
    let run = snapshot("completed", None);
    emit(BenchEvent::Done { run });
}

/// True when row `i + 1` of `rows` waits before it (`delay_s`), so the between-tests pause is skipped (the row's own wait runs).
/// Always the list the run loop walks (`rows`: after the burst plan dropped cells or a sweep replaced the list), never `cfg.tests`.
fn next_row_has_delay(rows: &[TestSpec], i: usize) -> bool {
    rows.get(i + 1).and_then(|n| n.delay_s).is_some()
}

pub fn human(b: u64) -> String {
    let g = b as f64 / 1e9;
    if g >= 1.0 {
        format!("{g:.1} GB")
    } else {
        format!("{:.0} MB", b as f64 / 1e6)
    }
}

/// Harness switches (MAPIO_BENCH_*): the value as text; a value that is not valid Unicode is refused, never
/// guessed at with replacement characters.
#[cfg(test)]
pub(super) fn env_text(name: &str, v: Option<std::ffi::OsString>) -> Result<Option<String>, String> {
    v.map(|v| v.into_string().map_err(|raw| format!("{name} is not valid Unicode: {raw:?}"))).transpose()
}

/// Reads a MAPIO_BENCH_* switch from this process's environment (`env_text` rules; panics on a refused value).
#[cfg(test)]
pub(super) fn bench_env(name: &str) -> Option<String> {
    env_text(name, std::env::var_os(name)).unwrap_or_else(|e| panic!("{e}"))
}

pub fn load_history(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}
pub fn save_history(path: &Path, runs: &[serde_json::Value]) {
    // A data folder that is a link is never written to.
    #[cfg(all(windows, feature = "gui"))]
    if path.parent().is_some_and(crate::settings::is_reparse_point) {
        return;
    }
    #[cfg(not(all(windows, feature = "gui")))]
    if path.parent().and_then(|p| std::fs::symlink_metadata(p).ok()).is_some_and(|m| m.file_type().is_symlink()) {
        return;
    }
    if let Ok(s) = serde_json::to_string(runs) {
        let _ = std::fs::write(path, s);
    }
}

#[cfg(all(test, unix))]
mod l7_tests {
    use super::*;

    /// with the shipped switch (off) the run is refused before `physical_info` opens or probes the device.
    #[test]
    fn the_linux_switch_is_checked_before_any_device_is_touched() {
        assert!(linux_raw_switch_check(LINUX_RAW_READS_ENABLED).is_ok(), "Linux raw reads are on (2026-12-01, UP-1 passed)");
        assert!(linux_raw_switch_check(false).is_err());
        assert!(linux_raw_switch_check(true).is_ok());
    }
}

#[cfg(test)]
mod exit_wait_tests {
    use super::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn exit_waits_for_a_worker_that_finishes_its_cleanup() {
        let stop = Arc::new(AtomicBool::new(false));
        let held = stop.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(held);
        });
        assert!(wait_for_worker_exit(&stop, Duration::from_secs(5)), "the worker ended inside the limit");
        t.join().unwrap();
    }

    #[test]
    fn exit_gives_up_on_a_worker_that_never_ends() {
        let stop = Arc::new(AtomicBool::new(false));
        let _held = stop.clone();
        let t0 = Instant::now();
        assert!(!wait_for_worker_exit(&stop, Duration::from_millis(200)));
        assert!(t0.elapsed() < Duration::from_secs(2), "bounded");
    }
}

#[cfg(test)]
mod rc1_tests {
    use super::*;
    use crate::drive_thermal::ThermalSnapshot;

    fn snap(wctt: u32, temp_k: u16) -> ThermalSnapshot {
        ThermalSnapshot { temp_k: Some(temp_k), warn_temp_k: Some(343), crit_temp_k: Some(383), wctt_min: Some(wctt), cctt_min: Some(0), tmt1_count: Some(0), tmt2_count: Some(0), tmt1_s: Some(0), tmt2_s: Some(0), ..Default::default() }
    }

    /// RC-1: the row-level producer raises `throttled` / `link_downtrained` / `throttle_unchecked` across all of a row's
    /// passes (start snapshot before the first pass, end after the last), keeps the snapshots, and never duplicates a flag.
    #[test]
    fn a_row_gets_its_thermal_flags_and_snapshots() {
        let mut r = TestResult { flags: vec!["host_limited".into()], ..Default::default() };
        apply_thermal(&mut r, snap(10, 313), snap(11, 330));
        assert_eq!(r.flags, vec!["host_limited", "throttled"]);
        assert_eq!(r.thermal_start.as_ref().and_then(|s| s.wctt_min), Some(10));
        assert_eq!(r.thermal_end.as_ref().and_then(|s| s.wctt_min), Some(11));
        apply_thermal(&mut r, snap(11, 330), snap(11, 343));
        assert_eq!(r.flags, vec!["host_limited", "throttled"], "no duplicate");
        let mut clean = TestResult::default();
        apply_thermal(&mut clean, snap(10, 313), snap(10, 320));
        assert!(clean.flags.is_empty());
        let mut unk = TestResult::default();
        apply_thermal(&mut unk, ThermalSnapshot::default(), ThermalSnapshot::default());
        assert_eq!(unk.flags, vec!["throttle_unchecked"]);
        assert_eq!((unk.thermal_start, unk.thermal_end), (None, None), "an empty snapshot is not saved");
        let v = serde_json::to_value(&clean).unwrap();
        assert_eq!(v["thermal_end"]["temp_k"], 320);
    }

    /// `above_link_ceiling` (link_ceiling.rs): raised from the row's own rate and its snapshot links, once, and only when
    /// the link is known and the rate is above what it can carry.
    #[test]
    fn a_row_above_its_link_ceiling_is_flagged_once() {
        let linked = |wctt: u32| ThermalSnapshot { link: Some("PCIe 4.0 ×4".into()), ..snap(wctt, 313) };
        let mut r = TestResult { bytes_r: 9_000_000_000, secs: 1.0, ..Default::default() };
        apply_thermal(&mut r, linked(10), linked(10));
        assert_eq!(r.flags, vec!["above_link_ceiling"]);
        apply_thermal(&mut r, linked(10), linked(10));
        assert_eq!(r.flags, vec!["above_link_ceiling"], "no duplicate");
        let mut ok = TestResult { bytes_r: 7_000_000_000, secs: 1.0, ..Default::default() };
        apply_thermal(&mut ok, linked(10), linked(10));
        assert!(ok.flags.is_empty(), "7 GB/s is possible on Gen4 x4");
        let mut unknown = TestResult { bytes_r: 9_000_000_000, secs: 1.0, ..Default::default() };
        apply_thermal(&mut unknown, snap(10, 313), snap(10, 313));
        assert!(!unknown.flags.iter().any(|f| f == "above_link_ceiling"), "no link label, no flag");
    }

    /// the per-pass step the run loop calls, with counting readers: which read happens at which pass.
    #[test]
    fn thermal_window_step_reads_full_at_pass_0_and_log_at_the_first_measured_pass() {
        let full = || snap(10, 313);
        let log = || ThermalSnapshot { warn_temp_k: None, crit_temp_k: None, ..snap(11, 330) };
        // No warm-up: one full read before pass 0, nothing after.
        let (mut cur, calls) = (None, std::cell::RefCell::new(Vec::new()));
        for k in 0..3 {
            thermal_window_step(k, false, &mut cur, || { calls.borrow_mut().push(("full", k)); full() }, || { calls.borrow_mut().push(("log", k)); log() });
        }
        assert_eq!(calls.into_inner(), vec![("full", 0)]);
        assert_eq!(cur.as_ref().and_then(|s| s.wctt_min), Some(10));
        // Warm-up: full before the warm-up, then one log read before the first measured pass, merged with the full one.
        let (mut cur, calls) = (None, std::cell::RefCell::new(Vec::new()));
        for k in 0..3 {
            thermal_window_step(k, true, &mut cur, || { calls.borrow_mut().push(("full", k)); full() }, || { calls.borrow_mut().push(("log", k)); log() });
        }
        assert_eq!(calls.into_inner(), vec![("full", 0), ("log", 1)]);
        let s = cur.unwrap();
        assert_eq!((s.wctt_min, s.warn_temp_k, s.crit_temp_k), (Some(11), Some(343), Some(383)), "counters from the log read, thresholds from the full one");
    }

    /// the start snapshot is taken before the first measured pass, so a discarded warm-up (and the gap after
    /// it) is outside the thermal window.
    #[test]
    fn the_thermal_window_starts_at_the_first_measured_pass() {
        assert_eq!(thermal_start_pass(false), 0);
        assert_eq!(thermal_start_pass(true), 1);
        // Warm-up raises WCTT 10 -> 11; the measured passes leave it at 11: not throttled.
        let wctt_before_pass = [10u32, 11, 11];
        let start = snap(wctt_before_pass[thermal_start_pass(true) as usize], 330);
        let mut r = TestResult::default();
        apply_thermal(&mut r, start, snap(11, 330));
        assert!(r.flags.is_empty(), "{:?}", r.flags);
    }
}

#[cfg(test)]
mod purge_hold_tests {
    use super::*;

    #[test]
    fn a_format_that_may_have_reached_the_drive_keeps_the_disk_offline_at_the_run_end() {
        assert!(hold_workers_unproven(false, true), "post-send failure: finish(true), offline + marker");
        assert!(hold_workers_unproven(true, false));
        assert!(!hold_workers_unproven(false, false), "a pre-send refusal may restore the disk");
    }

    #[test]
    fn the_hold_reason_follows_what_may_have_happened_to_the_drive() {
        use super::super::offline::HoldReason::*;
        assert_eq!(hold_reason(false, false, false), None);
        assert_eq!(hold_reason(true, false, false), Some(Workers));
        assert_eq!(hold_reason(true, true, true), Some(FormatWithWorkers), "the format line shows and so do the workers");
        assert_eq!(hold_reason(true, false, true), Some(FormatWithWorkers), "no online check while a worker may write");
        assert_eq!(hold_reason(false, true, true), Some(FormatUnverified), "unverified wins over a verified change");
        assert_eq!(hold_reason(false, false, true), Some(FormatChanged));
    }

    #[test]
    fn the_wait_message_never_says_restart_and_a_users_offline_blocks_the_format() {
        let m = sector_wait_message(512, Some(4096), "");
        assert!(m.contains("format-check") && m.contains("Do not restart") && !m.contains("restart or rescan is needed"), "{m}");
        assert!(purge_blocked_by_users_offline(true).unwrap().starts_with("Refused:") && purge_blocked_by_users_offline(false).is_none());
        use super::super::offline::HoldReason::*;
        assert_eq!(sanitize_reason(FormatUnverified), SanitizeUnverified);
        assert_eq!(sanitize_reason(FormatWithWorkers), SanitizeWithWorkers);
        assert_eq!(sanitize_reason(Workers), Workers);
    }

    #[test]
    fn the_wait_message_names_the_drive_state_and_never_invents_zero_byte_sectors() {
        let m = sector_wait_message(512, Some(4096), "");
        assert!(m.contains("secure erase was sent") && m.contains("4096-byte") && m.contains("offline"), "{m}");
        let m = sector_wait_message(512, None, "access denied");
        assert!(m.contains("could not read the disk") && m.contains("access denied") && !m.contains("0-byte"), "{m}");
    }

    #[test]
    fn the_flags_and_messages_follow_the_command_that_was_sent() {
        let rows = || vec![TestResult::default()];
        let mut r = rows();
        let m = apply_hold_end_for(&mut r, &HoldEnd::Moved, true, true).unwrap();
        assert!(m.contains("Sanitize") && !m.contains("secure erase") && !m.contains("Disk Management"), "{m}");
        assert!(r[0].flags.iter().any(|f| f == FLAG_RAW_TARGET_HOLD_MOVED_SANITIZE));
        let mut r = rows();
        apply_hold_end_for(&mut r, &HoldEnd::RestoreFailed("x".into()), true, true);
        assert!(r[0].flags.iter().any(|f| f == FLAG_DISK_LEFT_OFFLINE_SANITIZE) && !r[0].flags.iter().any(|f| f == FLAG_DISK_LEFT_OFFLINE_FORMAT));
        let mut r = rows();
        apply_hold_end_for(&mut r, &HoldEnd::Lost, true, true);
        assert!(r[0].flags.iter().any(|f| f == FLAG_RAW_TARGET_HOLD_LOST_SANITIZE));
        let mut r = rows();
        let m = apply_hold_end_for(&mut r, &HoldEnd::Moved, true, false).unwrap();
        assert!(m.contains("secure erase") && r[0].flags.iter().any(|f| f == FLAG_RAW_TARGET_HOLD_MOVED_FORMAT));
    }
}

#[cfg(test)]
mod pts_io_rule_tests {
    /// Optional cross-language fixture: pass the JSON array of toConfig outputs.
    /// No benchmark runner, target, device or OS preparation is involved.
    #[test]
    #[ignore = "requires exported MapIO profile fixture"]
    fn consumer_catalog_preflight() {
        let data = std::fs::read(std::env::var_os("MAPIO_PROFILE_FIXTURE").unwrap()).unwrap();
        let configs: Vec<super::BenchConfig> = serde_json::from_slice(&data).unwrap();
        assert!(!configs.is_empty());
        for cfg in configs {
            for row in &cfg.tests {
                assert_eq!(super::row_refusal(row, &cfg, false), None, "{} / {}", cfg.label, row.name);
            }
        }
    }
    use super::*;

    #[test]
    fn linked_copy_preserves_every_source_byte_and_refuses_raw() {
        let size = 8u64 << 20;
        let t = TestSpec { name: "linked".into(), bs: 1 << 20, read_pct: 50, qd: 1, threads: 1,
            dist: Some("paired-copy".into()), min_bytes: Some(size), split_bytes: true, ..Default::default() };
        let cfg = BenchConfig { sync_q1: true, size_mb: 8, ..Default::default() };
        assert!(row_refusal(&t, &cfg, true).is_some());
        assert!(row_refusal(&t, &cfg, false).is_none());
        assert!(row_refusal(&TestSpec { qd: 2, ..t.clone() }, &cfg, false).is_some());
        let Some(dir) = crate::bench::scratch_dir("linked-consumer") else { return };
        let file = dir.join("linked.tmp");
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let traffic = std::sync::Arc::new(std::sync::Mutex::new(Traffic::default()));
        let mut opts = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true,
            write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false,
            error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(),
            topology: None, per_entry_stamp: false, sync_q1: true, tuning: Tuning::default(), buffers: Default::default() };
        opts.ident = Some(crate::bench::worker::prepare(&file, size, &opts, 42, &stop, &traffic, &|_| {}).unwrap());
        let before = std::fs::read(&file).unwrap();
        let r = run_test(&file, size, 1, &t, &opts, 42, &stop, &traffic, None, |_,_,_| {}).unwrap();
        let after = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        let _ = std::fs::remove_dir(&dir);
        let half = size as usize / 2;
        assert_eq!((r.bytes_r, r.bytes_w), (size/2,size/2));
        assert!(before[..half] == after[..half] && after[..half] == after[half..]);
    }

    fn pts_plan() -> crate::pts::PtsPlan {
        crate::pts::PtsPlan { strict: false, report_fields: Default::default(), test: crate::pts::PtsTest::Iops, class: crate::pts::PtsClass::Enterprise, qd: None, threads: None, continue_past_max: false, cell_secs: None, active_range_gib: None, lba_format: None, wipc_cap_secs: None, wsat_max_hours: None, access_bs: None, access_read_pct: None }
    }

    #[test]
    fn a_pts_run_bypasses_the_os_cache_and_leaves_write_through_as_set() {
        for wt in [false, true] {
            let mut cfg = BenchConfig { pts: Some(pts_plan()), unbuffered: false, write_through: wt, ..BenchConfig::default() };
            apply_pts_io_rules(&mut cfg);
            assert!(cfg.unbuffered, "clause 1.1: device-level I/O, so the OS cache is bypassed");
            assert_eq!(cfg.write_through, wt, "write-through is never forced: on Linux it puts FUA on every write (3.7)");
        }
    }

    #[test]
    fn a_non_pts_run_is_left_as_set() {
        let mut cfg = BenchConfig { pts: None, unbuffered: false, write_through: false, ..BenchConfig::default() };
        apply_pts_io_rules(&mut cfg);
        assert!(!cfg.unbuffered && !cfg.write_through);
    }

    #[test]
    fn write_through_is_noted_per_os_and_off_adds_nothing() {
        assert_eq!(pts_write_through_note(false), None);
        let note = pts_write_through_note(true).expect("write-through on is always noted");
        if cfg!(target_os = "linux") {
            assert!(note.starts_with("3.7:") && note.contains("every write carries FUA"), "{note}");
        } else {
            assert!(note.contains("sends no FUA") && !note.starts_with("3.7:"), "{note}");
        }
    }
}

#[cfg(test)]
mod live_serial_tests {
    use super::{chosen_or_live_serial, raw_write_needs_serial, telemetry_device_serial};

    #[test]
    fn a_raw_run_that_writes_is_refused_without_a_serial() {
        for blank in ["", "  "] {
            assert!(raw_write_needs_serial(3, blank, true).unwrap_err().starts_with("Refused:"));
            assert!(raw_write_needs_serial(3, blank, false).is_ok());
        }
        assert!(raw_write_needs_serial(3, "SN1", true).is_ok());
    }

    #[test]
    fn the_unix_telemetry_serial_never_falls_back_to_an_empty_configured_serial() {
        assert_eq!(telemetry_device_serial("", "S-LIVE"), "S-LIVE");
        assert_eq!(telemetry_device_serial("S-TYPED", "S-LIVE"), "S-TYPED");
        assert_eq!(telemetry_device_serial("", ""), "", "no live serial stays empty; the device path then refuses");
    }

    #[test]
    fn a_raw_read_run_with_no_serial_binds_to_the_drives_own_serial() {
        assert_eq!(chosen_or_live_serial("", " S-LIVE "), "S-LIVE");
        assert_eq!(chosen_or_live_serial("   ", "S-LIVE"), "S-LIVE");
        assert_eq!(chosen_or_live_serial("", ""), "", "an empty drive serial stays empty so the gates refuse it");
    }

    #[test]
    fn a_typed_serial_still_wins_when_a_caller_gives_one() {
        assert_eq!(chosen_or_live_serial("S-TYPED", "S-LIVE"), "S-TYPED");
    }
}

#[cfg(test)]
#[test]
fn request_width_and_stream_span_are_checked_before_io() {
    assert!(check_block_size("wide", (1u64 << 32) + 4096, u64::MAX).is_err());
    let mut t = TestSpec { bs: 4096, ..Default::default() };
    t.streams = Some(vec![super::spec::StreamSpec { name: "child".into(), bs: 2 << 20, threads: 1, qd: 1, seq: true, read_pct: 0, rate_mbps: None }]);
    assert!(check_request_span(&t, 1 << 20, 512).is_err());
    assert!(check_request_span(&t, 2 << 20, 4096).is_ok());
    t.offset_mb = Some(1);
    assert!(check_request_span(&t, 2 << 20, 4096).is_err());
    t.offset_mb = Some(u64::MAX);
    assert!(check_request_span(&t, u64::MAX, 4096).is_err());
    t.offset_mb = None;
    t.streams.as_mut().unwrap()[0].bs = 512;
    assert!(check_request_span(&t, 2 << 20, 4096).is_err());
}

#[cfg(test)]
#[test]
fn copy_sweep_requires_a_matching_directory_and_only_owned_files() {
    let root = super::test_root().join(format!("sweep-copy-{}", std::process::id()));
    let dir = root.join(format!("{}42-123", sys::DIR_PREFIX));
    std::fs::create_dir_all(&dir).unwrap();
    mark_files(&dir, "copy", 1).unwrap();
    let file = dir.join("f_000000.bin");
    let unrelated = dir.join("f_000001.bin");
    std::fs::write(&file, []).unwrap();
    std::fs::write(&unrelated, []).unwrap();
    assert!(matches!(&sweep_root(&root, &|_| false)[..], [Swept::Kept(..)]));
    assert!(file.exists() && unrelated.exists());
    std::fs::remove_file(unrelated).unwrap();
    assert_eq!(sweep_root(&root, &|_| false), vec![Swept::Removed(dir)]);
    std::fs::remove_dir(root).unwrap();
}

#[cfg(test)]
#[test]
fn combine_external_passes_computes_spread_flags_and_applies_headline_policy() {
    let mk = |mbps: f64, iops: f64, extra_flag: Option<&str>| {
        let mut flags = vec![super::external::FLAG_EXTERNAL_TOOL.to_string()];
        if let Some(f) = extra_flag {
            flags.push(f.to_string());
        }
        TestResult {
            name: "ext".into(),
            mbps,
            iops,
            passes: 1,
            pass_mbps: vec![mbps],
            flags,
            latency_source: "external_tool".into(),
            external_passes: vec![super::external::Outcome {
                tool: "fio".into(),
                engine: "windowsaio".into(),
                requested_seconds: 5,
                bytes_per_s: Some(mbps),
                ..Default::default()
            }],
            ..Default::default()
        }
    };
    let inputs = vec![
        mk(100_000_000.0, 25_000.0, None),
        mk(150_000_000.0, 37_500.0, Some("too_few_ios")),
        mk(120_000_000.0, 30_000.0, None),
    ];

    let peak = combine_external_passes(inputs.clone(), 3, HeadlinePolicy::Peak);
    assert_eq!(peak.passes, 3);
    assert_eq!(peak.pass_mbps, vec![100_000_000.0, 150_000_000.0, 120_000_000.0]);
    assert_eq!(peak.external_passes.len(), 3);
    assert_eq!(peak.median_mbps, Some(120_000_000.0));
    assert_eq!(peak.min_mbps, Some(100_000_000.0));
    assert_eq!(peak.max_mbps, Some(150_000_000.0));
    assert!(peak.pass_cv.is_some());
    assert_eq!(peak.headline_policy, HeadlinePolicy::Peak);
    assert!((peak.mbps - 150_000_000.0).abs() < 1e-6);
    assert!(peak.flags.contains(&FLAG_PASSES_APART.to_string()));
    assert!(peak.flags.contains(&"too_few_ios".to_string()));

    let med = combine_external_passes(inputs, 3, HeadlinePolicy::Median);
    assert_eq!(med.headline_policy, HeadlinePolicy::Median);
    assert!((med.mbps - 120_000_000.0).abs() < 1e-6);
    assert!((med.iops - 30_000.0).abs() < 1e-6);
}

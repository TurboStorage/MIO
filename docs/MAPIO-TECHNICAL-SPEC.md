# MapIO technical specification

This document summarizes MapIO's benchmark engine and its measurement boundaries. See the timing contract and benchmark catalog for details and limitations.

## 1. What MapIO is

MapIO is a desktop storage tool for Windows and Linux (Tauri app with a Rust core, plus the `mapio-bench` command line). It shows live disk, file, memory and GPU activity, and it runs storage benchmarks with its own I/O engine. Recorded settings and validity flags help explain a run; they do not guarantee comparable or uncontaminated results.

## 2. Specification at a glance

| Area | MapIO today |
|---|---|
| Platforms | Windows and Linux (desktop app and `mapio-bench` CLI). Availability and proof vary by platform; see `docs/PLATFORM-FEATURES.md`. |
| I/O engines | Windows: overlapped I/O on an I/O completion port. Linux: io_uring, with pread/pwrite fallback when needed features are unavailable. |
| Targets | A test file MapIO creates and fills; an existing file (read-only, change-detected); or a raw disk behind identity and in-use gates. |
| Workload controls | Block size, queue depth per thread, threads, read %, random or sequential, uniform / zipf / pareto / normal distributions, no-repeat random map, rate cap and think time (open-loop pacing), fsync every N, flush per write, ramp, warm-up pass, repeat passes, time or byte targets, steady-state rounds with a cap, TRIM share of the test file before a pass, preallocation, SPRandom preconditioning, read-back verify (a write run on raw targets). |
| Placement | No pinning, round robin (as DiskSpd `-ag`), spread across physical cores first, L3-local, or an explicit CPU list; thread priority. Pin failure fails the test. |
| Data written | Random, zero, repeat, unique or CDM-style buffers; random and unique writes can carry per-block tags. Compressibility and dedupe shares are configurable. |
| Measurements | Throughput (median or peak pass, labeled), IOPS, latency average and p50 to p99.9999999 and max from a 64-per-octave histogram, intended latency on paced rows, per-pass statistics (coefficient of variation, 95% median interval), 100 ms series, Little's-law queue depth with host-held time split out, per-worker CPU, cycles and migrations, drive temperature and throttle counters at row start and end, PCIe link. |
| Validity checks | Quiet gate before every run (CPU, background disk I/O), `too_few_ios` per percentile, `host_limited`, `engine_fallback`, `cached_open_suspected`, `throttled`, `link_downtrained`, queue depth not applied, and more on every row. |
| Drive profile | Fill and recovery measurements with per-second throughput, temperature, stop rules and a wear cap. File-backed and raw targets have different scope; a profile can write substantial data. |
| Safety | Raw writes need the ERASE confirmation, an exclusive hold on the disk, and a disk with no mounts, partitions, holders, swap, boot role or filesystem signature (on Windows a Microsoft Reserved partition does not count as boot role; an EFI system or WinRE partition does, and any partition still refuses a raw write); Windows takes the disk offline for the run and puts it back. |
| Outputs | Run record JSON with a manifest (OS, driver, firmware, link, power plan, filesystem, drive identity), fio job export, history and comparison views. |
| Tests | Fixture and platform tests cover selected behavior; a passing test does not establish hardware performance or full platform parity. |

## 3. How a run works

1. **Plan.** The runner turns a profile into one worker thread per configured thread, each with its own file handle or ring. Any setting the run cannot honor is refused before any I/O, with the reason shown (for example a distribution on a sequential row, compress on an all-read row, or a latency target, which MapIO does not treat as a control).
2. **Gate.** A quiet gate samples CPU and background disk activity. Depending on the run configuration, a failed check can be recorded as a warning or cause a refusal. Drive health may also be collected when available.
3. **Prepare.** The test file is created and filled using the selected preparation pattern (or an existing file is opened read-only, or a raw disk is locked by serial). Optional: TRIM share, preallocation, SPRandom preconditioning. Verify on a raw target first stamps the range from the 1 MiB edge reserve to the reserve plus the test size (`fill_range`, through a serial-checked writable open), rounded to whole 4 KiB. That run is a write run (ERASE confirmation, lock and exclusive open); the contents count as known-valid only after the fill, and the UI warns that verify overwrites the test range.
4. **Measure.** Each worker keeps its queue depth of requests in flight in fixed slots: submit a batch, wait for completions, record each one, resubmit the slot. Completions count only inside the measurement window, which ends at a stamped stop time, not at a poll tick.
5. **Judge.** Statistics are built from the histograms; a stalled attempt can be retried and its status recorded.
6. **Record.** The row, its flags, the drive state before and after, and the manifest are saved; the test file is deleted.

## 4. The engine

**Shared core** (`runner.rs`, `worker.rs`, `stats.rs`). Per-worker slot pools refilled on completion, three loop modes (batched default, DiskSpd-style lookaside, blocking QD1), open-loop pacing whose schedule never resets after a stall (`worker.rs:481-489`), and one clock read per completion batch, with an optional per-completion stamp (`worker.rs:856`, `spec.rs:195-198`).

**Windows** (`sys_windows.rs`). Overlapped `ReadFile`/`WriteFile` with `FILE_FLAG_NO_BUFFERING` and optional write-through, completions pulled in batches of up to 64 with `GetQueuedCompletionStatusEx` (`sys_windows.rs:1677-1698`), thread pinning with `SetThreadGroupAffinity`. Raw disks: serial-bound volume lock and dismount, disk held offline for the run (restored on exit, including on Ctrl+C or console close). The raw gate does not mark a disk as boot or system because of a GPT Microsoft Reserved partition, which every Windows-initialized GPT disk has; an EFI system or WinRE partition still does, and any partition still refuses raw writes. Reads of a disk that has a Microsoft Reserved partition but no EFI system or WinRE partition are now allowed.

Passthrough uses SCSI READ(16) through `IOCTL_SCSI_PASS_THROUGH_DIRECT`. Each `DeviceIoControl` call is counted as finished inside the call or as pending. Windows pass-through rows with more than one outstanding I/O carry `passthrough_not_overlapped` and a `passthrough_issue` record. They are excluded from ranking and comparisons. Measured behavior depends on the host and device; the flag is not a throughput comparison.

**Linux** (`sys_unix.rs`). io_uring ring per worker, set up with single-issuer and deferred task-run when the kernel allows and stepping down when it does not (`sys_unix.rs:395-424`); timed waits; pread/pwrite fallback flagged as `engine_fallback`. Raw disks: NVMe namespaces resolved by serial (multipath-aware), one exclusive O_EXCL hold for the run, audit of mounts, holders, partitions, swap, boot role and on-disk signatures through the held handle, O_DIRECT only, serial re-checked on every opened handle. Passthrough uses `io_uring_cmd` on the namespace's character device.

## 5. How MapIO measures

- **Window.** Throughput is bytes completed up to the stop stamp divided by the time to that same stamp; requests completing after the stop are drained but not counted. The known worst-case window error (one batch, once per run) is written down in `docs/TIMING-CONTRACT.md`.
- **Latency.** Default: from just before submit to the completion stamp. Paced rows also record time since the scheduled send as intended latency, with the submit-time view kept beside it. Every row records where its clock was read (`lat_stamp`).
- **Host-held time.** The run records estimated host-held time (`qd_host_held`); this is not a direct measurement of NAND service time.
- **Sample sufficiency.** A percentile is flagged `too_few_ios` unless it has at least 10/(1-q) samples behind it (p99.9999 needs 10 million; p99.99999, p99.999999 and p99.9999999 need 100 million, 1 billion and 10 billion).
- **Repeatability.** Each row reports every pass, the coefficient of variation, a distribution-free 95% interval for the median, and a flag when passes differ by more than 5%.

### The drive erase and the wait after it

- **Erase types.** Each carries the name of its own command, and the list shows what the drive reports: Sanitize (block), Sanitize (crypto), and NVMe secure erase (user data or crypto), which is NVMe command 80h with SES 1 or 2. An erase that has not yet completed and read back as erased on a real drive, on this system and by this route, is labeled experimental. The label stands once on the erase panel, at the erase type above the confirmation, and with the finished erase and in the report. It stays usable.
- **NVMe secure erase.** Linux sends command 80h as an admin command. Windows does not pass it on, so MapIO sends SCSI SANITIZE, which the in-box NVMe driver turns into 80h on a drive without that Sanitize action; on a drive that has the action Windows offers the Sanitize only. Some drives take it through a tunnel of their controller vendor instead. The LBA format stays the same, and drives with several namespaces, a shared controller, metadata or protection information are refused. The drive keeps no log of this erase: MapIO checks the drive's answer and reads its settings again, not the data.
- **Sanitize.** Technical details: SCSI SANITIZE (48h, service action 02h or 03h, IMMED 0), which the in-box NVMe driver sends as NVMe Sanitize, on Windows; NVMe Sanitize as an admin command on Linux. The end is read from the Sanitize Status log (81h). The call's own success code is not enough: a drive can return early. Only status 1 with MapIO's own action bits, new since the reading before the command, proves the erase. Anything else is shown as failed, unknown or NOT PROVEN.
- **Stuck erase.** When the log's progress stands still for twice the drive's own estimate (at least 300 s; 900 s without an estimate), the erase is called stuck, MapIO keeps the disk held (offline on Windows, an exclusive open on Linux) and no benchmark starts.
- **Wait for a quiet drive.** After an erase or a TRIM MapIO looks at the drive every 10 s: 32 random 4 KiB reads, the Sanitize Status log, the Format progress and namespace use, the OCP media counter where the drive has it, and the temperature. The run goes on after 120 s without a sign of work, or longer when the drive's own erase estimate says so.
- **What it can see.** A command still running, blocks still being released, flash written without host writes, a temperature rise, and reads that got slower.
- **What it cannot see.** Work that slows no read and moves no counter. Right after a whole-drive erase the reads touch no flash, so only the logs and the temperature speak; the quiet time is then longer. Only a power meter shows all of a drive's work. The thresholds have not been checked against one yet.
- **At the time limit** (30 minutes, or twice a longer quiet time) the run goes on, the result says the drive was not quiet, and its rows carry `drive_not_quiet`. A strict PTS run stops instead.
- **In the record:** each wait with what came before it, its length, how it ended, the reason in words and every look.

## 6. Evidence and limits

A shared profile or similar command line does not prove equivalent work or performance across tools, hosts or platforms. Match workload, target state, timing boundaries and cache settings, and report each run and its limitations. The [benchmark catalog](STORAGE-BENCHMARK-CATALOG.md) describes comparison controls; the [timing contract](TIMING-CONTRACT.md) records measurement boundaries and open proof gaps. PTS-like profiles are not a conformance claim.

MapIO includes probe and drive-safety code under `src-tauri/src/probe/`. Fixture tests, operating-system protections and hardware observations have different scope; none proves every device or recovery scenario. Raw-drive workflows can destroy data.

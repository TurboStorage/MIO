# MapIO storage benchmark catalog and parity gaps

This catalog describes the built-in profile registry, benchmark engine and cited upstream methods. It is not a hardware performance result.

## How to read this catalog

- **Profile approximation** means MapIO reproduces some workload dimensions; it does not mean output is a result from the named application or suite.
- **PTS-like** means a MapIO file-backed sequence inspired by SNIA PTS. It is not a SNIA PTS conformance run or submission.
- **Source-backed** means the workload shape has a named primary source. It does not establish that MapIO's result matches the source tool.
- **Parity unproven** means source paths or tests exist but a same-host, same-target, interleaved hardware comparison has not shown measurement parity or speed parity.

The app currently registers 31 built-in profiles plus the custom template: 5 consumer, 15 prosumer, and 11 enterprise. The separate reviewer workflow catalog has Tom's Hardware consumer/AI flows and a PC Perspective paced-QoS flow. The live registry and workflow definitions are the source of truth; older landscape and parity documents are research snapshots and can lag code.

## Existing coverage in this checkout

| Area | Current MapIO coverage | What it can support | Constraint / qualification |
| --- | --- | --- | --- |
| Consumer synthetic | CDM-style read/write and mixed profiles, quick check, cache probe, cold model load | Short sequential and random transfer shapes and warm/cold behavior probes | CDM-style rows use MapIO's own engine and settings; they are not CrystalDiskMark scores. Cache-state conclusions need a controlled dataset larger than available memory and explicit cold/warm conditions. |
| Queue-depth and workload grids | Iometer-style 4K and 128K sweeps; block size, queue depth, threads and read-mix controls | Find scaling knees and compare operation-size/read-write dimensions | It is not Iometer's scheduler or report format. A sweep is a sequence of MapIO rows. |
| Pacing and QoS | Fixed and Poisson arrivals; a reviewer workflow freezes a common absolute IOPS ladder from pilot evidence | Compare latency and achieved throughput at the same offered rate, and compare fixed with stochastic arrivals | PC Perspective workflow is paced single-stream QoS, not foreground latency while a second stream writes concurrently. Offered rate must be shared across compared drives. |
| Recovery and sustained writes | Write-to-read and idle recovery; steady-state random write; PTS-like stages | Observe post-write recovery, idle intervals and a measured steady-state window | File-backed preparation does not establish device-wide preconditioning or SNIA PTS state. State the test file/span and conditioning. |
| Database and AI patterns | Database patterns, checkpoint, loader, KV spill, MoE streaming, vector DB and MLPerf-shaped profiles | Explore representative request sizes, read/write ratios, concurrency, checkpoint phases and storage pressure | Most are workload approximations. Without a real application capture, dataset, and matching app result, they are not application-suite scores. |
| Tail latency | Enterprise tail profile, saved histograms, per-second series and validity indicators | Report percentiles with sample counts and compare tail shape | Check `too_few_ios`, accepted failures, host-limited flags, pooled-vs-per-worker cohort, and histogram resolution before interpreting tails. |
| Timing and occupancy | Intended-arrival and submit-time latency views, per-second throughput/latency, engine calibration, replay busy time | Separate pacing delay from submit-to-completion; report wall-clock and busy-time bandwidth; measure the no-device software floor | Busy-time bandwidth exists for trace rows; it does not explain device internals. Engine calibration is CLI-only and null-engine results are not hardware performance. |
| Data integrity | Stamped block headers, CRC32C payload checks, per-block generation tracking, on-read and write-then-verify modes | Validate data paths and report mismatches independently from throughput | Raw verify setup writes the selected range first; it is a write workload and requires the raw-target gates. It does not prove power-loss durability. |
| Trace capture and replay | MapIO trace recording/replay, replay scale and idle cap | Reproduce a supplied compatible I/O sequence and inspect repeatability | A parser/engine is not a representative trace library. MapIO does not capture other apps' I/O; no vetted, licensed corpus or application harness is included. |
| Windows/Linux engine | IOCP on Windows; io_uring on Linux with blocking fallback on unsupported kernels; common row model and tests | Exercise similar workload settings on both OSes | Similar configuration is not proof of equivalent kernel/filesystem behavior, I/O completion timing, driver path, or device performance. Bare-metal Linux and same-session cross-tool evidence remain necessary. |

## Newly added runnable profiles

### `jesd219-enterprise`

The JESD219 enterprise endurance workload's request mix: random, 40% reads and 60% writes, twelve transfer sizes (512 B 4%, 1K to 3.5K 1% each, 4K 67%, 8K 10%, 16K 7%, 32K 3%, 64K 3%; the seven sub-4K sizes are the standard's "runt" transfers) and three address zones (50% of accesses to the first 5% of the space, 30% to the next 15%, 20% to the rest, fio `zoned:50/5:30/15:20/80`), at the fio 3.43 example's QD256 x 4 jobs with 4 KiB offset alignment. The size mix runs on the queued loops (each size once), the engine takes any whole multiple of 512 bytes, and a file target on a volume with 4096-byte logical sectors refuses the sub-4K lines before any I/O when unbuffered. It is a 120 s burst on a test file: the workload pattern only, not an endurance verification. JESD219's client workload is trace-based and has no size table, so there is no client preset.

Sources: JEDEC JESD219 (listed September 2010; JESD219A July 2012; current edition JESD219A.01, June 2022); the table and zones are from the JC-64.8 chair's JEDEC-hosted presentation (A. Cox, "JEDEC SSD Specifications Explained"), because the standard's own text was not available to this session and was not read; [fio 3.43 `jesd219.fio` example](https://raw.githubusercontent.com/axboe/fio/fio-3.43/examples/jesd219.fio).

### `poisson-offered-load`

This is a 4K random 70/30 row with Poisson arrivals, total offered rate of 10,000 IOPS across four workers, a 30-second ramp, and a 120-second measurement. It is a starting point; for drive comparisons, use one frozen absolute offered-load ladder derived from an unpaced pilot and report attempted, issued, missed, completed and late arrivals where available. It is not a same-target interference test.

Sources: [fio 3.43 `rate_process=poisson` option](https://github.com/axboe/fio/blob/fio-3.43/HOWTO.rst#L4109-L4116), MapIO's pacer in `src-tauri/src/bench/worker.rs`.

### `ssdiq-zipf-write`

This adds one SSD-iq-inspired workload dimension: 4K random writes with Zipf 0.8, QD32 across four workers, 30-second ramp, and 120-second measurement. MapIO supports this distribution in its random-offset generator, so this is runnable as a regular prosumer row.

This is not an SSD-iq reproduction. The method does not implement SSD-iq's two-zone 80/20 access mix, preconditioning, OCP physical-write accounting, or concurrent dedicated latency probe. The upstream code study also found material paper-to-tool caveats: its script's probe uses the configured queue depth rather than the paper's stated QD1, and some unsupported WAF counters become zero. Treat the MapIO row as the Zipf-skew axis only; unavailable device counters must remain unavailable.

Source: [SSD-iq paper, PVLDB 18 (2025)](https://www.vldb.org/pvldb/vol18/p4295-haas.pdf).

### `sqlite-wal-durability`

This adds three 4K QD1 write rows that sync every 1, 10, or 100 operations. It is a controlled way to show how sync cadence changes small-write latency and throughput, inspired by SQLite's WAL durability settings. MapIO issues block I/O to its test file; it does not run SQL, append WAL records, lock transactions, or checkpoint the database. The sync count is per worker and only meaningful here because each row has one worker.

Sources: [SQLite WAL documentation](https://www.sqlite.org/wal.html), [SQLite commit and synchronous guidance](https://developer.android.com/topic/performance/sqlite-performance-best-practices), MapIO's per-worker `fsync_every` in `src-tauri/src/bench/worker.rs`.

### `locality-response-fingerprint`

This is a diagnostic scan over four active address windows (64 MiB, 256 MiB, 1 GiB, and 4 GiB) at QD1 and QD32, using the same 4K random-read shape and a fixed seed. Plot latency, throughput, achieved queue depth, and temperature against active span. The useful output is the response curve and any knee, not a single winner score.

This design is intentionally layer-agnostic: a knee may reflect controller mapping cache, device cache, firmware behavior, host limits, or run order. It does not name a cache or claim SLC size. Repeat with multiple seeds and randomized row order before drawing a device conclusion.

## More innovative directions

These aim to make MapIO explain *why* a workload changes, not just rank drives by one headline number.

1. **Storage response surface:** jointly sample active working-set size, queue depth, offered rate, and read/write mix. Use a coarse grid first, then spend more rows around changes in p99 latency, throughput slope, or achieved queue depth. Save every probe and confidence/validity reason; never interpolate across host-limited or thermally throttled rows. The locality fingerprint is a first one-axis slice of this surface.
2. **State-transition tomography:** compose burst writes, fixed idle intervals, and small read/write probes into one timed experiment. Plot throughput, tail latency, temperature, host writes, and device counters through the sequence to reveal cache exhaustion and recovery dynamics. Label inferred transitions as hypotheses; only device-side counters or controlled validation can identify the physical cause.
3. **Deadline service envelope:** for an application trace or offered-load ladder, show the fraction of operations that finish before deadlines at each arrival rate, alongside throughput, p99/p99.9, missed arrivals, and drain time. This makes a capacity-versus-quality curve instead of reducing QoS to one average latency or peak IOPS point.
4. **Cross-layer path differential:** send the same validated data pattern and workload through file IO, raw device, passthrough, and (on Windows) DirectStorage paths, then compare completion boundaries, CPU time, queue fill, and destination (system memory/GPU memory). Keep each path's semantics explicit and use checksum validation so faster transfer is not mistaken for equivalent work.
5. **Useful-work-per-cost envelope:** pair useful bytes or completed application operations with energy, host CPU time, temperature rise, and device writes. MapIO already has CPU and some device-write/thermal telemetry; energy is a missing sensor. Do not estimate joules from TDP or wall power without an actual calibrated power source.

These ideas depend on trustworthy inputs. The response surface needs rate-level SLO search; state-transition tomography needs a composable phase controller; deadline envelopes need same-target concurrent streams or faithful trace replay; useful-work-per-cost needs synchronized power measurement. Those dependencies are tracked below rather than implied by the current profiles.

## Product concepts that could make MapIO distinctive

1. **Drive behavior fingerprint, not a single score.** Give each drive a compact radar/curve set for burst response, sustained write, read locality, latency-under-load, idle recovery, and thermal behavior. Show coverage and confidence beside every axis; missing telemetry stays unknown. This avoids pretending one weighted score is meaningful for gaming, databases, AI checkpoints, and endurance at once.
2. **Evidence-led slowdown diagnosis.** When a curve changes, show candidate explanations (host saturation, queue underfill, thermal limit, workload locality, device write cliff) with supporting and contradicting signals, then recommend the smallest safe follow-up probe. For example, a temperature rise alone is not proof of throttling; require the drive's throttle counter or a repeatable response change after a controlled idle interval. Phrase the result as “consistent with” until a discriminating test confirms it.
3. **Portable reproduction capsule.** Export a self-contained bundle with the profile and expanded row settings, MapIO build hash, reference-tool commands/job files, target class and redacted identity, filesystem/OS/driver/link facts, per-pass rows, histograms, telemetry, and validity reasons. A teammate should be able to see exactly what differed before rerunning. Any rerun that writes must keep MapIO's target confirmation and safety gates; importing a capsule must never auto-start it.
4. **Workload twin and fidelity map.** Let a user supply an application trace or an external result, then display how closely each MapIO profile matches its block-size, read/write, locality, pacing, concurrency, sync, and file-shape dimensions. Mark unmatched dimensions and never collapse a partial match into an “equivalent benchmark” badge. This turns the profile catalog into an explainable mapping tool.
5. **Personal baseline drift watch.** Compare a drive against its own prior fingerprint after firmware, OS, driver, or filesystem changes. Alert on a statistically meaningful shape change, not a tiny score delta, and link the shift to the changed run-manifest fields. Require enough repeated data and keep new hardware or target-state cohorts separate.

### Implemented first slice in this checkout

The Analysis view now has **Storage insights & fingerprint**. This is a working first slice of the five concepts above, with deliberate limits:

- The device fingerprint shows coverage for burst read/write, steady-state writes, offered-load rows, active range, recovery-labeled runs, and thermal/device telemetry. It does not yet plot a joined response surface or estimate confidence intervals.
- Evidence-led diagnosis flags incomplete runs, thermal counter increases, throughput transitions, queue underfill, CPU pressure, verification mismatches, I/O errors, serialized pass-through, and missing thermal evidence. It recommends follow-up probes; it does not claim a physical cause.
- The reproduction capsule exports row settings, metrics, histograms, series, thermal/drive telemetry, verification, and selected run context. It omits local trace/archive/error-log paths and raw serials, retains the serial hash with a sharing warning, and cannot launch I/O. It does not yet package a build hash, external-tool job files, or companion raw artifacts.
- The fidelity map ranks built-in profile rows over known workload dimensions and lists differences and unknowns. It does not yet ingest an external application trace or certify equivalence to another benchmark.
- Personal drift compares complete real-device runs only when serial hash, model, bus, filesystem, workload shape, engine, buffering, tracking state, and OS build match. It requires three prior runs, takes one median sample per run, and signals a change beyond max(5%, 3×MAD). It does not yet explain changes by linking manifest differences.

These are foundations, not a claim that every concept is complete. Next increments are a measured multi-axis response surface, trace/external-result ingestion with provenance, bundle import that only prepares a reviewable run, confidence intervals for repeated fingerprints, and drift explanations tied to changed manifest fields. Avoid opaque composite scores and unsupported causal claims.

## Workload families to ingest or run as external comparisons

These are distinct questions that one synthetic block profile cannot answer. Prefer importing a versioned official result or running its official harness when the metric depends on application work, filesystem behavior, or a multi-client system.

| Family | Useful source or reference | What to add to MapIO's storage section | Current boundary |
| --- | --- | --- | --- |
| Filesystem bandwidth and metadata | [IOR and mdtest](https://ior.readthedocs.io/en/latest/intro.html), IO500 | Keep bulk file throughput separate from create/stat/readdir/rename/unlink rates; cover directory topology and many-file distributions | No native deterministic multi-file metadata harness or MPI client model |
| AI training and checkpoints | [MLPerf Storage v3.0](https://mlcommons.org/benchmarks/storage/) and DLIO | Preserve workload IDs, fixed process/file counts, fsync-complete checkpoint duration, accelerator-utilization/pass rules, and dataset-to-RAM rules | MapIO patterns approximate selected I/O shapes; they do not implement the framework, emulated compute, full dataset, or scoring rules |
| AI image and enterprise file workloads | [SPECstorage Solution 2020](https://www.spec.org/products/fairuse/spec_storage/) | Track business metric (jobs/streams/builds), response time, operation mix, warmup, concurrency, and file-tree shape | System-level client/server suite; a single target-file run cannot stand in for it |
| Database engines | [RocksDB `db_bench` guide](https://github.com/meta/rocksdb/wiki/Benchmarking-tools), SQLite WAL | Keep database-level throughput/latency with engine version, dataset, cache, durability and compaction/checkpoint settings; compare MapIO durability microprofiles only as storage-side components | Existing DB patterns omit SQL/LSM logic, WAL layout, locking, compaction, indexes, and cache behavior |
| Windows storage path variants | [DiskSpd 2.3 options](https://github.com/microsoft/diskspd/wiki/command-line-and-parameters) | Add an explicitly labeled Windows IoRing comparison; record submission batch, registered-buffer mode, cache flags, affinity, and effective path. Evaluate BypassIO as a separate read-only NTFS cohort | DiskSpd IoRing and BypassIO require Windows 11; BypassIO also requires NTFS, unbuffered read-only I/O. MapIO has IOCP; BypassIO state reported by DirectStorage is not a general benchmark BypassIO mode. DiskSpd 2.3 changed defaults, so older cohorts need a rebaseline |
| Cross-platform independent engines | elbencho, xNVMe, vdbench | Treat elbencho/vdbench as independent file-engine baselines; xNVMe as an NVMe/pass-through comparison; preserve each engine and backend as a separate cohort | Their semantics and platform implementations need per-run validation; no parity follows from a similar command line |
| Engine-overhead ceilings | fio `t/io_uring`, SPDK/FEMU | Use no-device calibration and virtualized/kernel-bypass runs to separate application, kernel, and device contributions | SPDK driver binding is not a suitable casual comparison on production/test devices; use a VM/emulator |
| Consumer/game traces | PCMark 10 Storage, 3DMark Storage | Import the official trace score and raw phase timing; retain each game/app trace separately and report busy-time plus wall-clock bandwidth | MapIO's replay path can replay compatible traces, but there is no official PCMark/3DMark workload corpus or score implementation |
| Flash aging and cache behavior | SNIA PTS, fio steady-state methods, SSD-iq | Add disclosed precondition/steady-state rounds, rolling stability, time-to-write-cliff, fill-state cohorts, and post-idle recovery | Existing steady-state rows are file-backed approximations; no purge or validated device-wide conditioning is performed |

For AI results, separate the *storage service* measure from application result: MLPerf uses real data and framework reads while simulating accelerator compute, imposes per-workload utilization thresholds, and enforces dataset-versus-client-memory constraints. A MapIO row that has the same nominal block size is not a comparable MLPerf result. Similarly, SPECstorage reports workload-specific business metrics and response time; do not aggregate unlike workloads into one generic IOPS score.

## Comparison conditions: captured versus still uncontrolled

The run manifest already captures many comparison conditions, and reports unknown values with reasons. That is a strength; the presence of a field still does not prove the value was comparable across runs.

| Condition | MapIO records today | Remaining control or interpretation needed |
| --- | --- | --- |
| Target identity and shape | Target kind/mode, filesystem type, logical/physical sector sizes, target size and path hash, contents-known-valid status, link negotiated/capable, model/firmware/driver | Preserve the exact file-vs-raw cohort and volume/namespace, confirm the test region is actually allocated and initialized, and inspect any unknowns. File target hash is not a guarantee of identical physical extents or flash translation state. |
| Filesystem and host filters | Filesystem type; Windows/Linux version and driver context | Record filesystem version, allocation unit/cluster size, mount options, compression/dedup/encryption, sparse/compressed-file state, antivirus/indexing/filter drivers, and remote/local status. These can change latency and the path a file request takes. |
| Device state | Logical fill level and trim history; host-write and NVMe thermal/health counters where available; start/end temperature, thermal thresholds and link state | Volume free space is not NAND over-provisioning. Record purge/precondition history, hours since trim, idle/settle interval, power-loss-protection/cache policy, wear/health deltas, and whether background GC or SLC cache transitions occurred. Several are currently unknown by design. |
| I/O contract | Block size, alignment, range, queue depth × workers, read/write mix, distribution, pacing, seed, sync/flush settings, engine, buffer placement, compression/dedupe/refill settings in the row spec | Verify the *applied* settings in the saved result, not only the profile request. Report the exact latency start/end semantics and whether sync time is inside the reported metric. Keep data compressibility and dedupe dimensions fixed or explicitly varied. |
| Host load and topology | Quiet-gate samples, machine-wide CPU series, per-worker CPU/achieved QD/pinning, affinity/NUMA, power plan; distinct-drive groups can run in parallel | Record background disk traffic and competing processes for the full run, interrupt/DPC load, CPU frequency/governor and thermal state, memory pressure, PCIe root/NUMA topology, other active devices, and whether other benchmarks share CPU or link bandwidth. The quiet gate is a sampled precondition, not continuous proof of isolation. |
| Temperature and observer effects | Per-second drive telemetry and before/after thermal snapshots/counters; live collection can be paused and is recorded | Establish sensor validity and sampling gaps. A/B short runs with telemetry on/off to quantify observer overhead; sampling frequency and command traffic can matter at QD1. Separate drive temperature from controller, GPU, CPU, and room temperature when those are the bottleneck. |
| Repeats and uncertainty | Per-pass results, median/min/max, coefficient of variation and a distribution-free median interval when sample count supports 95% confidence; default headline may be fastest unless changed | A three-pass median usually cannot support a 95% distribution-free interval. Use enough randomized/interleaved repetitions to estimate noise, report the interval or explicitly say it is unavailable, and avoid ranking differences smaller than run-order and A/A variation. Fixed random seeds improve repeatability but should be varied across replicated cohorts. |
| Failures and completeness | Failed requests, error budget, cancellation/stop state, replay truncation, host-limited/thermal/queue flags, post-window drains | Keep failed, partial, timed-out, stopped, truncated, and insufficient-tail-sample results out of unqualified rankings. Report what completed after the measured window and whether counters/telemetry cover the same interval. |

Several of these controls are product opportunities: continuously correlate host disk activity with each pass; show unknown manifest fields beside comparison validity; display the exact applied cache/durability and test-file allocation state; and add a repeat plan that randomizes tool order and seeds while recording A/A noise.

## Additional source-driven gaps and parity evidence

### Passthrough scaling limits

Passthrough and native file I/O use different paths and completion semantics. A requested queue depth does not establish achieved concurrency, and similar settings do not establish performance parity.

**Needed:** keep the warning visible in results and prevent a serialized pass-through row from being headlined as device-ceiling scaling. Compare paths in an interleaved same-host test with matched conditions.

### Rate-level latency SLO search

MapIO's `LatencySearch` finds the highest queue depth that meets a percentile target; `RateCurve` varies offered rate but can stop on average latency only. Neither currently searches for the highest offered IOPS at fixed workload and queue depth that meets a p99 or p99.9 target.

**Needed:** add a bounded rate search with a frozen workload, explicit rate semantics, minimum valid tail samples, host-limit handling, monotonicity/noise policy, and a final confirmation point. Keep it distinct from the existing queue-depth search. Evidence: `src-tauri/src/bench/sweep.rs` (`SweepPlan::RateCurve`, `LatencySearch`, and `after_curve`).

### OCP and device-state coverage

MapIO has partial NVMe log 02h telemetry and a drive-profile workflow with fill percentage, trim history, host-written delta, safety stops, and cleanup. Host-written-since-purge/trim, idle-temperature baseline, SLC cache estimate, and a trim-and-settle state lifecycle need explicit evidence. Separate OCP targets still need coverage: CacheBench, Fileappend/IO.go filesystem-stall workloads, whole-device sequential fill, trim rate/latency, and C3h Latency Monitor reads. The current C0h WAF path is partial and lacks known OCP-format hardware proof. C5h Set Features changes device state and must not be treated as a passive telemetry read.

**Needed:** add a controlled fullness matrix (for example 0/50/75/90% logical fill, with documented trim/settle state and repeated reads/writes), plus source-mapped OCP rows where safe and supported. Keep volume fullness separate from NAND utilization and do not infer SLC cache size without a validated method. Source: [OCP Datacenter NVMe SSD 2.7](https://www.opencompute.org/documents/datacenter-nvme-ssd-specification-v2-7-final-pdf-1).

### Checkpoint shape and filesystem metadata

The current checkpoint profiles mostly model large sequential transfers. A recent checkpoint study reports that many small, uncoalesced tensor writes can substantially reduce throughput through metadata overhead, and that filesystem-aware aggregation changes the result. That behavior is not represented by a large-file sequential row. The current block-I/O profiles also do not measure create/open/stat/rename/unlink or directory traversal latency.

**Needed:** add a separately labeled checkpoint-shape workload with many files and configurable tensor/chunk sizes, sync cadence, directory layout, and aggregation; measure both data throughput and metadata operation latency. Include cleanup checks and cold/warm cache conditions. Keep it separate from block-device throughput scores. Source: [arXiv:2512.24511](https://arxiv.org/abs/2512.24511), alongside the existing metadata gap above.

### External trace capture and workload provenance

MapIO's own trace recording and replay exist. What is missing is capturing another application's disk I/O on Windows or Linux. A cache-access trace or request-level KV trace is not a block-I/O trace; mapping one to storage requires preserving that distinction, the time scale, request sizes, locality, and application phases.

**Needed:** build or ingest a consented/licensed external capture path, produce a trace-quality/provenance report, and keep cache/request traces in their own workload class.

### Linux live monitoring and calibration discoverability

The CLI has an engine-overhead calibration (`mapio_bench engine-calibrate`) on both platforms, but the GUI does not expose it. Separately, Linux live disk monitoring lacks request latency percentiles and size histograms because there is no block-request probe; that OS-monitoring gap is distinct from benchmark-run histograms.

**Needed:** expose or document calibration in the UI if it is intended for regular comparisons; track Linux live telemetry separately and avoid implying that a benchmark result supplies continuous system-wide disk latency.

### Cross-tool version drift

Cross-tool claims need pinned versions and exported job settings. In particular, DiskSpd 2.3 changed defaults and added an IoRing engine; results compared with an older DiskSpd-based MapIO reference can differ because of engine and default changes, even when the workload label is the same.

**Needed:** pin the exact tool version, command line/job file, defaults, engine, OS build and affinity settings in every imported comparison. Re-baseline when a reference tool changes these semantics. Source: [Microsoft DiskSpd documentation](https://github.com/microsoft/diskspd/wiki).

### Flash cache cliff and steady-state transitions

The current catalog has recovery, steady-state, and fullness concepts, but not a joined time-series method that identifies when a drive leaves its burst cache, enters garbage-collection steady state, or recovers after idle. Fixed windows can miss the transition or average it away. The landscape review records recent changepoint/kernel steady-state detection research as a candidate analysis step.

**Needed:** retain per-second throughput, latency, temperature, and device counters through long writes; mark transition estimates with confidence and minimum-data rules; then validate detections against controlled repeated runs. Keep observed transitions separate from a model's prediction. This is analysis over real time series, not a new device-side metric.

### Durability and power-loss semantics

The SQLite adaptation exposes MapIO sync cadence, but an OS flush completion is not proof of survival under power loss. Storage durability claims need the application/database's actual write protocol, filesystem semantics, device-cache policy, and ideally a controlled power-failure test platform.

**Needed:** report requested and effective sync/flush behavior and app-level durable-commit latency. Keep power-cut testing as a distinct lab capability; never infer it from an fsync row or routine benchmark run.

## Highest-value blind spots

### Same-target concurrent workload QoS

MapIO can synchronize runs on distinct drives and can run multiple workers within one row, but it cannot run a foreground latency stream and a separately configured interfering writer at the same time against one target. The PC Perspective workflow varies a paced single stream; checkpoint-interference stages currently ask for imported external baseline/concurrent/recovery results. Do not present these as native concurrent QoS.

**Needed:** one run coordinator with independently configured streams, a shared start/stop and target, stream-specific counters and latency histograms, per-stream arrival accounting, aggregate device load, CPU/host-limit attribution, and explicit phase records. Add tests that prove overlap, common timing, independent stream settings, correct stop/drain accounting, and that a concurrent row cannot be collapsed into a single-stream headline. Preserve equal offered load and phase metadata for cross-drive comparisons.

Evidence: `src-tauri/src/bench_group.rs` validates unique drive names for groups and starts a separate run per member; it is multi-drive orchestration, not same-target stream orchestration. `src/benchmarks/reviewer-workflows.ts` has import-only checkpoint interference phases and `src/benchmarks/reviewer-qos.ts` builds paced single-row stages.

### Cross-tool and cross-OS performance parity proof

Fixture and virtualized tests do not establish throughput or latency parity across operating systems. A source-compatible setting is not necessarily an equivalent kernel path.

**Needed:** pin tool/build/OS/kernel/filesystem/device firmware; use the same target region and state; run A/A noise-floor controls; interleave MapIO and references; use at least three runs per point; record affinity, power/governor, link, queue scaling, CPU and temperature; publish all runs and median/spread. Compare fio, DiskSpd, and workload-relevant tools with explicit matching submit, cache, fill, timing and completion-window semantics. Do not call MapIO faster or equivalent until deltas exceed measured noise and differences are explained.

Direct-I/O and write-through behavior require platform-specific validation.

### Size-mix fidelity and per-size results

`size_mix` accepts 1 to 16 lines of any whole multiple of 512 bytes (the row's block size is the largest line), random rows, shares totaling 100, on the blocking QD1 path and on the queued loops (each size once). It records operations by size but not latency per size.

**Needed:** retain per-size latency histograms and errors; allow independent size/read/write/random shares; test share accounting and cross-platform behavior. The uncollapsed JESD219 enterprise profile (`jesd219-enterprise`) is built.

Evidence: `src-tauri/src/bench/runner.rs::size_mix_refusal`; `src-tauri/src/bench/spec.rs::SizeLine`.

### Application traces and representative datasets

Trace record/replay exists, but a parser is not a corpus. There is no checked-in, licensed, reproducible set of production traces with provenance, privacy review, trace-to-workload mapping, and expected validation. AI/database profiles are largely synthetic pattern models.

**Needed:** ingest public or consented traces with license and source hash; preserve operation type, sizes, offsets, timing, file identity and phase boundaries; provide anonymization and a trace-quality report; add small deterministic fixtures for tests and separate large datasets from the repository. Include application-level run references and a mapping from trace features to each built-in profile.

Evidence: `src-tauri/src/bench/trace_engine.rs` tests trace execution; application captures remain a separate requirement. Candidate public data source for investigation: [Baleen24 index](https://ftp.pdl.cmu.edu/pub/datasets/Baleen24/); check terms and format before adopting it.

### Metadata and multi-file workloads

The block-I/O engine is not a filesystem metadata benchmark. Database and loader patterns over a test file do not measure directory walks, create/open/stat/rename/unlink, many-small-file behavior, metadata contention, or end-to-end application startup.

**Needed:** add an explicitly separate metadata suite with deterministic tree generation, file-count/size distributions, parallelism, operation counts and per-operation latency. Include cold/warm cache protocol, cleanup verification, and equivalent Windows/Linux semantics. Compare with mdtest, IOR metadata, or application benchmarks without mixing those numbers into raw block-I/O scores.

### SNIA PTS and steady-state claims

The enterprise profiles contain PTS-inspired WIPC and steady-state stages, but a file-backed MapIO profile is not automatically PTS-conformant. PTS describes device-level stimulus and conditioning and requires disclosure of deviations from its procedure/platform. A 32 GiB test file and a “PTS” label alone do not establish a compliant DUT state.

**Needed:** label all such profiles “PTS-like” in picker and result; list deviations per row; add the applicable full purge/precondition, capacity-scaled stimulus, measurement-window and test-platform steps before claiming conformance. Keep official PTS results separate from approximate local profiles.

Source: [SNIA SSS PTS 2.0.2](https://www.snia.org/sites/default/files/2025-02/SNIA-SSS-PTS-2.0.2.pdf). The source states that PTS is designed for repeatable device-level testing and requires disclosure of differing hardware, software, settings and steps.

### Stronger workload validation and external-suite adapters

MLPerf Storage covers multi-stage training, checkpointing, KV-cache and vector-database workloads on local filesystems and network/object stores; MapIO's profiles approximate selected storage shapes but do not implement the complete benchmark harness, dataset, application stack, accelerator synchronization, submission rules or scoring. Similar caveats apply to PCMark, 3DMark, IOR/mdtest, db_bench and other application suites.

**Needed:** prefer official tools for official scores. For MapIO comparisons, import the raw artifact plus exact suite version, preset, dataset identity, phases, environment and provenance; add adapters only where schema and evidence are preserved. Do not name a profile as an MLPerf result.

Sources: [MLPerf Storage v3.0 release](https://github.com/mlcommons/storage/releases/tag/v3.0), [MLPerf Storage test suite](https://github.com/mlcommons/storage/blob/main/tests/README.md).

### Device-side counters and latency attribution

OS benchmark telemetry cannot alone establish NAND service time, firmware queueing, write amplification, or thermal throttling. Device log support and accessibility vary by vendor, controller and transport; missing telemetry must remain “unavailable,” not zero.

**Needed:** record counter source, validity, units and before/after deltas; preserve unsupported/read-error distinctions; correlate device busy/temperature/throttle evidence with each measurement window. Validate device logs against authoritative protocol specs and real supported hardware before using them to explain a result.

Sources: [OCP Datacenter NVMe SSD Specification 2.7](https://www.opencompute.org/documents/datacenter-nvme-ssd-specification-v2-7-final-pdf-1), [SNIA PTS 2.0.2](https://www.snia.org/sites/default/files/2025-02/SNIA-SSS-PTS-2.0.2.pdf).

## Parity checklist before making a “parity or better” claim

1. Compare the same test question, not just the same block size: throughput, closed-loop latency, intended-arrival QoS, steady state, application time, metadata, and recovery are distinct outcomes.
2. Match offered load, queue depth semantics, worker count, request-size and read/write distribution, random distribution, target range, file/direct mode, write-cache policy, data compressibility, ramp, measurement window, and stop/drain rule.
3. Publish each run, not only the best; report median and spread and measure A/A noise first.
4. Report latency definition (submit-to-completion or intended-arrival-to-completion), histogram resolution, percentile sample counts, and post-stop completion handling.
5. Verify achieved queue depth with Little's law and per-worker scaling; a requested depth is not evidence that the load reached the device.
6. Record target identity, fill/trim state, cache, filesystem, OS/kernel/driver, CPU/NUMA affinity, power state, PCIe link, temperatures, and tool versions.
7. Keep file-backed, raw-device, RAM-disk, virtualized, and synthetic/unpartitioned-target results in separate cohorts. Never infer NAND performance from a RAM disk or an uninitialized/deallocated region.
8. Test Windows and Linux separately, then compare only controlled same-device sessions. A shared profile is not proof that O_DIRECT and FILE_FLAG_NO_BUFFERING or io_uring and IOCP behave identically.

## Sources and related research

- [fio 3.43 HOWTO](https://github.com/axboe/fio/blob/fio-3.43/HOWTO.rst) and its [JESD219 example](https://raw.githubusercontent.com/axboe/fio/fio-3.43/examples/jesd219.fio).
- [SNIA SSS PTS 2.0.2](https://www.snia.org/sites/default/files/2025-02/SNIA-SSS-PTS-2.0.2.pdf).
- [Microsoft DiskSpd documentation](https://github.com/microsoft/diskspd/wiki).
- [MLPerf Storage v3.0](https://github.com/mlcommons/storage/releases/tag/v3.0).
- [OCP Datacenter NVMe SSD 2.7](https://www.opencompute.org/documents/datacenter-nvme-ssd-specification-v2-7-final-pdf-1).
- [Platform feature overview](PLATFORM-FEATURES.md).

These references define useful methods and tool behavior; they do not certify MapIO's implementation or performance. Profile results still require the run-specific method and system record described in the storage benchmark design procedure.

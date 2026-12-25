// Help text for the benchmark configurator, setup wizard and execution blueprint.
// Each entry is spread into <InfoTip {...BENCH_HELP.key} />.
// `sources` is review metadata: "repo-ui" = wording already shipped in the UI
// (kept as-is), "code" = checked against the named file, "fio" = fio option name
// (meaning still to be checked against the fio man page), "NEEDS SOURCE" = a
// storage-engineering claim that has not been verified and must be sourced or cut.
// InfoTip shows `sources` only in dev builds.

export interface BenchHelpEntry {
  title: string;
  text: string;
  detail?: string;
  sources: readonly string[];
}

export const BENCH_HELP = {
  // ---- Sweep and latency search ----
  sweep: {
    title: "Sweep",
    text: "Runs one test many times while one value steps: queue depth (doubling), a latency-target search over queue depth, or a rate curve. Every step is a normal, validated row.",
    sources: ["repo-ui: BenchEditor.tsx sweep label"],
  },
  latencyTarget: {
    title: "Latency target",
    text: "The latency the chosen percentile must stay at or under. The search raises queue depth while the target holds and stops at the last depth that passes.",
    detail: "Tail percentiles need enough samples. A 99.999% target on a short run rests on very few slow requests.",
    sources: ["repo-ui: BenchEditor.tsx latency target label", "NEEDS SOURCE: search algorithm (confirm in engine code)", "NEEDS SOURCE: sample-count rule for tail percentiles"],
  },
  latencyPercentile: {
    title: "Percentile",
    text: "The percentile the latency target is judged on. p50 is the typical request; p99 and above show the slow tail that users and databases feel.",
    sources: ["repo-ui: BenchEditor.tsx percentile label", "NEEDS SOURCE: p50 / p99 meaning in a storage context"],
  },

  // ---- Core per-row parameters ----
  block: {
    title: "Block size",
    text: "Bytes per I/O request. Small and large requests exercise different workloads; access order is selected separately.",
    detail: "Must be a multiple of 512 bytes. Match the workload you care about; the Block-size mix field sets several sizes in one row.",
    sources: ["repo-ui: BenchEditor.tsx block size title", "NEEDS SOURCE: which block sizes suit which workload"],
  },
  readPct: {
    title: "Read %",
    text: "Share of requests that are reads. 100 is read-only, 0 is write-only. Mixed ratios approximate server or database traffic.",
    sources: ["repo-ui: BenchEditor.tsx Read % title"],
  },
  queue: {
    title: "Queue (QD)",
    text: "Requested I/O depth per worker thread. Actual in-flight requests and performance depend on the engine and workload.",
    detail: "Requested outstanding I/O is QD x threads; the achieved depth may differ.",
    sources: ["repo-ui: BenchEditor.tsx Queue title", "NEEDS SOURCE: Little's law citation (Little 1961)"],
  },
  queueSearchMax: {
    title: "Search max QD",
    text: "The highest queue depth the latency search may try. The search stops at this depth even if the target still holds.",
    sources: ["repo-ui: BenchEditor.tsx search max title", "NEEDS SOURCE: search algorithm (confirm in engine code)"],
  },
  queueRangeFirst: {
    title: "Range first QD",
    text: "The first queue depth of the doubling range. Each later step doubles it.",
    sources: ["repo-ui: BenchEditor.tsx range first title"],
  },
  queueRangeLast: {
    title: "Range last QD",
    text: "The last queue depth of the doubling range. Steps stop once they pass this value.",
    sources: ["repo-ui: BenchEditor.tsx range last title"],
  },
  threads: {
    title: "Threads",
    text: "Worker threads that issue I/O. Requested outstanding I/O is QD x threads; actual depth may differ.",
    sources: ["repo-ui: BenchEditor.tsx Threads title", "NEEDS SOURCE: CPU cost remark"],
  },
  outstanding: {
    title: "Outstanding",
    text: "The requested total in-flight I/O across threads (QD x threads). Actual in-flight I/O may be lower.",
    sources: ["code: BenchEditor.tsx outstanding()"],
  },
  secs: {
    title: "Seconds",
    text: "Requested measured duration of the row. Empty uses the profile default. Other stop conditions can change the actual duration.",
    sources: ["repo-ui: BenchEditor.tsx Secs title", "NEEDS SOURCE: burst vs sustained with cache fill"],
  },
  ramp: {
    title: "Ramp",
    text: "Warm-up seconds at the start of a row that are not included in its measured results.",
    sources: ["repo-ui: BenchEditor.tsx Ramp title"],
  },
  idle: {
    title: "Idle",
    text: "Pause in seconds before this test starts. 0 starts immediately. It overrides the Test pause interval for this row.",
    sources: ["repo-ui: BenchEditor.tsx Idle title"],
  },
  sync: {
    title: "Sync (FlushFileBuffers)",
    text: "Requests a flush after every write, as in some sync-log workloads. Performance and durability depend on the storage stack.",
    sources: ["repo-ui: BenchEditor.tsx Sync title", "NEEDS SOURCE: size of the slowdown (do not quote a number unsourced)"],
  },
  pre: {
    title: "Pre (conditioning row)",
    text: "Runs as a conditioning pass and is left out of the measured curves. It does not by itself prove the drive reached a particular state.",
    sources: ["repo-ui: BenchEditor.tsx Pre title"],
  },
  steadyMetric: {
    title: "Steady-state metric",
    text: "The signal the steady-state rule judges: MB/s, IOPS or latency. Latency needs full accounting, not the lean setting.",
    detail: "Steady state here follows the window-and-slope idea of SNIA PTS; check the exact thresholds before quoting any.",
    sources: ["repo-ui: BenchEditor.tsx steady_metric title", "NEEDS SOURCE: SNIA PTS steady-state thresholds"],
  },
  stopConditions: {
    title: "Stop conditions",
    text: "Rules that end a row early: a time limit, or steady state. Steady state ends a row once the chosen metric stays inside its window.",
    sources: ["NEEDS SOURCE: stop-condition wording against the engine"],
  },

  // ---- Passes and timing ----
  passes: {
    title: "Passes",
    text: "Measured repetitions of each test. Run-to-run spread shows whether a result is repeatable. Use at least 3 passes for a comparison.",
    sources: ["repo-ui: BenchEditor.tsx Passes label", "NEEDS SOURCE: 3-pass minimum"],
  },
  aggregate: {
    title: "Aggregate",
    text: "How passes are combined. Median is recommended because one outlier pass does not move it. Peak picks the fastest pass, so report it only as a peak.",
    sources: ["repo-ui: BenchEditor.tsx aggregate title"],
  },
  pauseBetween: {
    title: "Pause between tests and passes",
    text: "Seconds between tests and passes. 0 runs back-to-back, which is stress. A pause lets controller caches and thermals recover, so results are cleaner but the run is slower.",
    sources: ["repo-ui: BenchEditor.tsx pause title", "NEEDS SOURCE: cache and thermal recovery claim"],
  },
  passPauseMs: {
    title: "Pass pause (ms)",
    text: "Pause between passes of the same test in milliseconds. 0 is back-to-back. Empty uses the Interval value.",
    sources: ["repo-ui: BenchEditor.tsx pass pause title"],
  },
  warmupPass: {
    title: "Warm-up pass",
    text: "Runs one discarded pass before the measured passes, so the first measured pass is not a cold start.",
    sources: ["repo-ui: BenchEditor.tsx warm-up label"],
  },

  // ---- File and OS path ----
  bypassCache: {
    title: "Bypass Windows cache",
    text: "Uses FILE_FLAG_NO_BUFFERING so the test reaches the drive, not RAM. Leave it on for drive numbers; off measures the OS file cache.",
    sources: ["repo-ui: BenchEditor.tsx bypass title"],
  },
  writeThrough: {
    title: "Write-through",
    text: "Requests synchronous writes using O_DSYNC on Linux and FILE_FLAG_WRITE_THROUGH on Windows. The effect on device cache and persistence depends on the operating system, driver and device. Off by default.",
    sources: ["repo-ui: BenchEditor.tsx write-through title"],
  },
  allowBusy: {
    title: "Allow busy drive",
    text: "Lets a run on C: or a busy drive continue when background I/O is over the quiet disk limit (Quiet disk under). The run is flagged quiet_gate_failed and records background MB/s and IOPS.",
    detail: "Results from a noisy drive are less trustworthy. Prefer a quiet machine.",
    sources: ["repo-ui: BenchEditor.tsx allow busy title", "NEEDS SOURCE: 'less trustworthy' is a judgement; keep as MapIO guidance"],
  },
  dataPattern: {
    title: "Data pattern",
    text: "Selects the data written by the workload. Random and repetitive patterns can exercise compression and caching differently.",
    sources: ["repo-ui: BenchEditor.tsx data pattern title", "NEEDS SOURCE: which controllers compress"],
  },
  verify: {
    title: "Verify (read-back)",
    text: "Every write carries a header (offset, worker, sequence, run id) and a CRC32C. Reads are checked; the first mismatch fails the run and names its offset.",
    detail: "Verification checks the data actually read under the selected mode; it is not proof of the entire drive's integrity. Compare speed only with runs using the same verification settings.",
    sources: ["repo-ui: BenchEditor.tsx verify title", "NEEDS SOURCE: 'costs throughput' (measure before quoting)"],
  },
  numa: {
    title: "NUMA placement",
    text: "Where the buffers sit. local puts them on the drive's NUMA node; node:N forces a node. With pinning, the pinning order is limited to that node.",
    detail: "Only matters on multi-socket or multi-node systems. Refused where the node is unknown.",
    sources: ["repo-ui: BenchEditor.tsx NUMA title"],
  },
  largePages: {
    title: "Large pages",
    text: "Puts the buffers on 2 MiB pages. Windows needs the Lock pages in memory right; Linux needs reserved huge pages. Refused with a reason when unavailable.",
    sources: ["repo-ui: BenchEditor.tsx large pages title", "NEEDS SOURCE: effect on TLB misses"],
  },
  separateBuffers: {
    title: "Separate buffers",
    text: "Starts each buffer on its own 16 MiB stride so threads do not share cache lines. Not applied with large pages.",
    sources: ["repo-ui: BenchEditor.tsx separate buffers title", "NEEDS SOURCE: cache-line sharing rationale"],
  },
  seed: {
    title: "Random seed",
    text: "A fixed seed makes offsets reproducible: same seed and same settings give the same offsets.",
    sources: ["repo-ui: BenchEditor.tsx randseed title", "fio: randseed", "NEEDS SOURCE: behaviour when the seed is empty"],
  },
  startSignal: {
    title: "Start / stop signal names",
    text: "Names of outside start and stop signals. The run waits at its start gate until another program sends the start. Empty turns this off.",
    sources: ["repo-ui: BenchEditor.tsx signal title"],
  },
  signalDir: {
    title: "Signal folder (Linux)",
    text: "Folder for the signal files. Use an absolute path that only you can write. Windows ignores this field.",
    sources: ["repo-ui: BenchEditor.tsx signal folder title"],
  },
  startWait: {
    title: "Start wait limit",
    text: "The longest the run waits at its gate for the start signal, in seconds. Past this, the run ends without starting and says so. Empty waits without a limit.",
    sources: ["repo-ui: BenchEditor.tsx start wait title"],
  },

  // ---- SPRandom precondition ----
  sprandom: {
    title: "SPRandom precondition",
    text: "Runs a steady-state invalidation pass (fio sprandom=1) after the file is created and before measuring. It measures the drive after a random-write history, not a fresh drive.",
    detail: "The pass writes the test file. Raw-disk runs need serial confirmation.",
    sources: ["repo-ui: BenchEditor.tsx SPRandom title", "NEEDS SOURCE: SanDisk SPRandom naming", "fio: sprandom"],
  },
  sprOp: {
    title: "SPRandom OP ratio",
    text: "Over-provisioning ratio for the invalidation pass. Default 0.15 (15%). Lower OP leaves less spare flash, so write amplification is expected to rise.",
    detail: "MapIO's calculator uses a simple model: WAF = 0.5 / OP + 0.7. It is an estimate, not a measurement.",
    sources: ["repo-ui: BenchEditor.tsx spr_op title", "code: offsets.rs compute_waf (model constant, not measured)", "fio: spr_op", "NEEDS SOURCE: WAF-vs-OP relation for the drive class"],
  },
  sprRegions: {
    title: "SPRandom regions",
    text: "How many regions the invalidation pass divides the file into. Default 100.",
    sources: ["repo-ui: BenchEditor.tsx spr_num_regions title", "fio: spr_num_regions", "NEEDS SOURCE: region count guidance"],
  },
  sprCache: {
    title: "SPRandom cache MiB",
    text: "A nonzero SSD cache size defers invalidation by one region. Zero disables deferral. The value may not exceed the modeled region size.",
    sources: ["repo-ui: BenchEditor.tsx spr_cache_size title", "fio: spr_cache_size", "repo: src-tauri/src/bench/runner.rs"],
  },

  // ---- Per-row knobs (the gear) ----
  offsetRange: {
    title: "Offset (MiB)",
    text: "Start of the active range inside the test file, in MiB.",
    sources: ["repo-ui: BenchEditor.tsx offset title", "fio: offset"],
  },
  sizeRange: {
    title: "Range size (MiB)",
    text: "Length of the active range inside the test file, in MiB. An empty value uses the remaining test range.",
    sources: ["repo-ui: BenchEditor.tsx size title", "fio: size", "NEEDS SOURCE: cache-size guidance"],
  },
  align: {
    title: "Alignment (bytes)",
    text: "Offset alignment in bytes. Empty uses the block size, so each request starts on a block boundary.",
    sources: ["repo-ui: BenchEditor.tsx align title", "fio: blockalign"],
  },
  distribution: {
    title: "Random distribution",
    text: "How random offsets are chosen: uniform spreads them evenly; zipf and pareto favour a hot set of blocks; normal clusters them.",
    detail: "Compare results with the same distribution and range settings.",
    sources: ["repo-ui: BenchEditor.tsx distribution title", "fio: random_distribution", "NEEDS SOURCE: skew rewards caching"],
  },
  noRepeatPermutation: {
    title: "No-repeat permutation",
    text: "Visits every slot once before any repeats. fio's default tracking. MapIO's default leaves this off, so offsets can repeat.",
    sources: ["repo-ui: BenchEditor.tsx no-repeat title", "fio: norandommap (MapIO default is the opposite)"],
  },
  rateIops: {
    title: "Rate cap (IOPS)",
    text: "Caps the IOPS across all threads. Use it to measure latency at a fixed demand instead of at peak.",
    sources: ["repo-ui: BenchEditor.tsx rate_iops title", "fio: rate_iops", "NEEDS SOURCE: latency-at-fixed-demand practice"],
  },
  rateMbps: {
    title: "Rate cap (MB/s)",
    text: "Caps throughput in MB/s across all threads.",
    sources: ["repo-ui: BenchEditor.tsx rate title", "fio: rate"],
  },
  arrival: {
    title: "Arrival pattern",
    text: "For a rate cap: fixed interval (default) or Poisson, with exponential gaps at the same average rate.",
    sources: ["repo-ui: BenchEditor.tsx arrival title", "fio: rate_process=poisson", "NEEDS SOURCE: real-world arrival claim"],
  },
  trimMix: {
    title: "TRIM in the mix",
    text: "Requests a TRIM for one block of the test file in this percent of turns, instead of a normal I/O request.",
    detail: "Test files only. Used on a blocking QD1 row with writes; unpaced.",
    sources: ["repo-ui: BenchEditor.tsx trim_pct title", "NEEDS SOURCE: garbage-collection effect"],
  },
  trimOptIn: {
    title: "TRIM opt-in",
    text: "Required before this row sends TRIM. Off by default. Turning it on does not turn on preallocation.",
    sources: ["repo-ui: BenchEditor.tsx trim opt-in title", "repo: src-tauri/src/bench/runner.rs"],
  },
  compressPct: {
    title: "Write compressibility %",
    text: "Controls the intended compressible share of write buffers. Match this setting when comparing workloads.",
    sources: ["repo-ui: BenchEditor.tsx compress title", "fio: buffer_compress_percentage", "NEEDS SOURCE: 0 as the honest choice"],
  },
  dedupePct: {
    title: "Write dedupe %",
    text: "Controls the intended deduplicated share of write data. Match this setting when comparing workloads.",
    sources: ["repo-ui: BenchEditor.tsx dedupe title", "fio: dedupe_percentage", "NEEDS SOURCE: dedupe-aware controller claim"],
  },
  fileCount: {
    title: "Test files",
    text: "Splits the test size over this many files and gives each worker its own (worker i uses file i mod count), like DiskSpd with one target per thread or fio nrfiles. File-system contention can change with the number of files. Data verification, TRIM shares and mixes, and trace replay or recording work on one file and refuse a count above 1. Created test files only.",
    sources: ["DiskSpd: one target per thread", "fio: nrfiles"],
  },
  thinkUs: {
    title: "Think time (us)",
    text: "Delay between I/Os in microseconds. It lowers the load and models an application that pauses between requests.",
    sources: ["repo-ui: BenchEditor.tsx think title", "fio: thinktime"],
  },
  burst: {
    title: "Burst",
    text: "After every N requests, the next one waits the Delay. Blocking QD1 rows only. Models bursty clients.",
    sources: ["repo-ui: BenchEditor.tsx burst title", "fio: thinktime_blocks"],
  },
  burstDelay: {
    title: "Burst delay (us)",
    text: "Delay after each burst, in microseconds.",
    sources: ["repo-ui: BenchEditor.tsx burst delay title", "fio: thinktime"],
  },
  warmSource: {
    title: "Warm write source",
    text: "Touches every 64-byte line of a write source before sending it. Applies to random and unique patterns with more than one request in flight and no compress share. Default: on for Linux. On Windows, on only when every request size in the row is 1 MiB or larger; each stream of a stream row decides for itself.",
    sources: ["repo: src-tauri/src/bench/worker.rs warms_source"],
  },
  freshData: {
    title: "Fresh data per write",
    text: "Replaces this percentage of each write buffer with new random data before every write. Blocking QD1 path only.",
    sources: ["repo-ui: BenchEditor.tsx fresh data title"],
  },
  blockMix: {
    title: "Block-size mix",
    text: "Several block sizes in one random row, at any queue depth, with a share for each, for example 4k:70,64k:30. The row's block size must be the largest size; above QD1 each size appears once.",
    detail: "Shares add up to 100.",
    sources: ["repo-ui: BenchEditor.tsx bssplit title", "fio: bssplit"],
  },
  flushEvery: {
    title: "Flush every N writes",
    text: "Forces a flush after every N writes. Available only on the blocking QD1 path.",
    sources: ["repo-ui: BenchEditor.tsx flush every title"],
  },
  errorBudget: {
    title: "Error budget",
    text: "Failed requests this test tolerates before it stops. Empty stops on the first failure. Failures are flagged in the result and never used as the headline.",
    detail: "Refused on a raw device.",
    sources: ["repo-ui: BenchEditor.tsx error budget title"],
  },
  traceReplay: {
    title: "Replay trace",
    text: "Replays a recorded I/O trace (fio iolog v2/v3 or blkparse text) instead of the generated pattern. One thread.",
    detail: "The name is a file in MapIO's trace folder, never a full path.",
    sources: ["repo-ui: BenchEditor.tsx replay title", "fio: read_iolog"],
  },
  traceRecord: {
    title: "Record trace",
    text: "Writes every request this pass submits to a fio iolog v3 file, which fio can also read.",
    detail: "The name is a new file in MapIO's trace folder. An existing file is never overwritten.",
    sources: ["repo-ui: BenchEditor.tsx record title", "fio: write_iolog"],
  },
  ioEngine: {
    title: "I/O engine",
    text: "Win32 overlapped IOCP or Microsoft DirectStorage 1.4. Both use the same request size and submitted backlog, but DirectStorage is not queue-depth-equivalent to Win32.",
    sources: ["repo-ui: BenchEditor.tsx engine title", "NEEDS SOURCE: DirectStorage queue semantics"],
  },
  directStorage: {
    title: "DirectStorage options",
    text: "Compression format, GPU or system-memory destination, staging buffer, submit batch and CPU worker settings for the DirectStorage engine. Blank means the runtime default.",
    detail: "Zstd and GACL need CreateQueue1.",
    sources: ["repo-ui: BenchEditor.tsx DirectStorage labels", "NEEDS SOURCE: each DirectStorage setting's effect"],
  },

  // ---- Stop, error and quality flags ----
  latencyRefusal: {
    title: "Latency target refused",
    text: "The engine refuses this row until the latency target is cleared. A latency target is not a run control in MapIO.",
    sources: ["repo-ui: BenchEditor.tsx latency refusal"],
  },

  // ---- Setup wizard (global) ----
  rawDisk: {
    title: "Raw Physical Disk Mode",
    text: "Tests the whole physical disk and bypasses the file system. Writes destroy data on that disk, so MapIO asks you to confirm the drive serial first.",
    detail: "For drive-level numbers only. A file test on a spare drive is safer.",
    sources: ["repo-ui: BenchSetupWizard.tsx raw disk title", "repo: src-tauri/src/bench/runner.rs"],
  },
  perDriveWorkloads: {
    title: "Per-Drive Workload Assignment",
    text: "Gives each selected drive its own complete test profile, so drives can run different tests.",
    sources: ["repo-ui: BenchSetupWizard.tsx per-drive title"],
  },
  seqParallel: {
    title: "Sequential vs. Parallel Multi-Drive",
    text: "Sequential runs one drive after another. Parallel runs drives at the same time, which can contend for CPU, PCIe lanes and memory bandwidth.",
    sources: ["repo-ui: BenchSetupWizard.tsx sequential vs parallel title", "NEEDS SOURCE: contention claim"],
  },
  nativeVsExternal: {
    title: "MapIO native vs external engines",
    text: "MapIO's own engine, or an external tool (such as fio or DiskSpd) that runs the same test. Compare numbers only when both sides use the same settings.",
    sources: ["repo-ui: BenchSetupWizard.tsx engine title", "skill: parity-triage"],
  },
  speedUnit: {
    title: "Speed unit",
    text: "Decimal MB/s (1000 squared) matches drive spec sheets. Binary MiB/s (1024 squared) matches OS file sizes.",
    sources: ["repo-ui: BenchSetupWizard.tsx speed unit title", "NEEDS SOURCE: spec sheets use decimal units"],
  },
  testFileMiB: {
    title: "Test file (MiB)",
    text: "Larger files exceed the drive's DRAM and SLC cache, so they test sustained flash speed. 1024 MiB is the standard quick check.",
    sources: ["repo-ui: BenchSetupWizard.tsx test file title", "NEEDS SOURCE: cache-exceeding size rule"],
  },
  secondsPerTest: {
    title: "Seconds / test",
    text: "Minimum measurement duration per row. Longer durations reduce variance and expose thermal throttling.",
    sources: ["repo-ui: BenchSetupWizard.tsx seconds title", "NEEDS SOURCE: variance and throttling claim"],
  },
  targetOio: {
    title: "Target OIO",
    text: "Total outstanding I/Os (threads x QD) to aim for. With Always scale workers on, MapIO first sets threads to the physical core count and splits the rest into QD per worker.",
    sources: ["repo-ui: BenchSetupWizard.tsx target OIO title", "code: BenchSetupWizard.tsx Always scale workers (confirm split rule)"],
  },
  quietCheck: {
    title: "Quiet Check",
    text: "Checks the machine is idle before measuring: CPU load and background disk I/O against the quiet limits (defaults 10% CPU, 10 MB/s and 200 IOPS). A failed check is a warning on the run and the run goes on, unless Refuse when not quiet is on.",
    sources: ["repo-ui: BenchEditor.tsx allow busy title", "repo-ui: BenchProgressHub.tsx Quiet Check"],
  },
  prepareFile: {
    title: "Prepare File",
    text: "Allocates and fills the test file before the measured rows, so the allocation cost is not part of the measurement.",
    sources: ["NEEDS SOURCE: fill excluded from timing (confirm in engine)"],
  },
  verifySave: {
    title: "Verify & Save",
    text: "Writes the result record and charts. Set the verify and headline policy here.",
    sources: ["repo-ui: BenchProgressHub.tsx Verify & Save"],
  },
  stepSprandom: {
    title: "SPRandom step",
    text: "A precondition pass that runs in the sequence before the workloads. See SPRandom precondition.",
    sources: ["UI not yet built"],
  },
  stepTrim: {
    title: "TRIM step",
    text: "Requests deallocation of a share of the test file. Requires opt-in on this row; raw devices and existing files are refused.",
    sources: ["Not yet built"],
  },
  driveMapRepeats: {
    title: "Drive map repeats",
    text: "Runs the whole matrix this many times in a row, one after another. Each repeat is the full schedule with its recovery idles and TRIMs, and every row records its repeat number. The default is 1 (one pass). The volume plots the median of the repeats of each cell. Up to 10. More repeats mean more write cycles on the drive.",
    sources: ["MapIO engine: drive_map::expand_repeats"],
  },
  driveMapRotate: {
    title: "Rotate order between repeats",
    text: "Starts each repeat at a different cell, so a cell that runs first or last in the matrix does not always get the same position. Read-only cells and write cells keep their own groups, so reads still run before writes. Off, every repeat runs in the same order.",
    sources: ["MapIO engine: drive_map::expand_repeats"],
  },
  driveMapTrim: {
    title: "Allow the recovery TRIM",
    text: "Lets the drive map deallocate its test file (a TRIM) after each recovery idle. Off, the first recovery TRIM refuses the run before any I/O. Only you set it: the run never turns it on. A TRIM empties the test file on the drive.",
    sources: ["MapIO engine: drive_map::recovery_steps and the operator's drive_map_trim_opt_in"],
  },
  stepIdle: {
    title: "Idle step",
    text: "Waits for the set duration before the next step. A pause does not prove the drive has recovered.",
    sources: ["86,400 s limit not yet built", "NEEDS SOURCE: recovery claim"],
  },
  prePassTrim: {
    title: "Pre-pass TRIM",
    text: "Deallocates the chosen share (0-100%) of the test file before each pass, so the controller sees freshly trimmed blocks.",
    detail: "Uses FSCTL_FILE_LEVEL_TRIM (punch-hole). Different from TRIM in the mix, which trims during a row.",
    sources: ["repo-ui: BenchSetupWizard.tsx pre-pass TRIM title", "NEEDS SOURCE: fresh-block effect on the controller"],
  },
  noRetest: {
    title: "Skip stall retest",
    text: "Stops MapIO from automatically retesting a row whose slowest 100 ms window dips below 70% of its average.",
    sources: ["repo-ui: BenchSetupWizard.tsx stall retest title", "NEEDS SOURCE: why 70% and 100 ms"],
  },
  backgroundTasks: {
    title: "Background tasks",
    text: "Normally paused during benchmarks so they do not disturb measurements. Turning this on marks the run.",
    sources: ["repo-ui: BenchSetupWizard.tsx background title"],
  },
  nvmeTelemetry: {
    title: "NVMe health telemetry",
    text: "Polls NVMe SMART and OCP health logs once per second during the run: temperature, throttling and write amplification.",
    sources: ["repo-ui: BenchSetupWizard.tsx telemetry title", "NEEDS SOURCE: which fields the drive reports"],
  },
  splitBytes: {
    title: "Split MB across threads",
    text: "Splits the MB total across threads and finishes when the slowest worker completes. Used for AI checkpoint tests.",
    sources: ["repo-ui: BenchEditor.tsx split MB title"],
  },
  assetSpan: {
    title: "Asset-pack span",
    text: "Span presets for asset-pack tests. 8 GiB is the default for DirectStorage. It deliberately goes past Microsoft's 4 GiB cap.",
    sources: ["repo-ui: BenchEditor.tsx asset-pack span title", "NEEDS SOURCE: Microsoft 4 GiB cap reference"],
  },
  assetPreset: {
    title: "Asset preset",
    text: "A deterministic, procedurally generated compressibility preset for DirectStorage asset data. The same preset gives the same data every run.",
    sources: ["repo-ui: BenchEditor.tsx asset preset title"],
  },
  fioExport: {
    title: "Export as fio job",
    text: "Writes the same tests as a fio job file, so you can cross-check MapIO's results with fio.",
    sources: ["repo-ui: BenchEditor.tsx fio job title"],
  },
  gearButton: {
    title: "Per-test knobs (gear)",
    text: "Opens the extra knobs for this row: range, alignment, distribution, rate cap, compress and dedupe, think time, fsync and more.",
    sources: ["repo-ui: BenchEditor.tsx gear title"],
  },
  runName: {
    title: "Run name",
    text: "Optional label saved with the result so you can find this run later in Results.",
    sources: ["repo-ui: BenchSetupWizard.tsx run name"],
  },
  affinity: {
    title: "Affinity",
    text: "Where worker threads run. Auto (the default) keeps a row's workers inside one L3 cache domain when the CPU has several and the workers fit; otherwise the OS places them. None leaves every row to the OS; the other modes pin each worker to one CPU.",
    sources: ["repo-ui: TuningControls.tsx Affinity select"],
  },
} as const satisfies Record<string, BenchHelpEntry>;

export type BenchHelpKey = keyof typeof BENCH_HELP;

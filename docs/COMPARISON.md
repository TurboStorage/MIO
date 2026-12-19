# Choosing a storage tool

MapIO combines a live drive recording, configurable file workloads and validity warnings in the same desktop app. Check the rows that matter for your test. A check mark says nothing about a tool’s measurement accuracy.

## Feature checklist

**✓** Built in · **◐** Optional tool, provider or edition · **·** Not established in the cited references · **—** Outside the tool’s purpose

CDM is CrystalDiskMark. PCMark refers to its Storage benchmarks. SMART is smartmontools, a health utility. The notes and links below give the scope of each comparison. An unknown entry is not evidence that a tool lacks the feature.

| Feature | [MapIO](../README.md) | [CDM](https://crystalmark.info/en/software/crystaldiskmark/crystaldiskmark-main-window/) | [DiskSpd](https://github.com/microsoft/diskspd/wiki/Command-line-and-parameters) | [fio](https://fio.readthedocs.io/en/latest/fio_doc.html) | [ATTO](https://www.atto.com/wp-content/uploads/WebCollateral/manuals/ATTO_Utilities_IO_Manual.pdf) | [Iometer](https://github.com/iometer-org/iometer/blob/7243b4da0fc108ea1297f3c1cde0d5e295c597a1/docs/Iometer.pdf) | [elbencho](https://github.com/breuner/elbencho) | [PCMark](https://benchmarks.ul.com/pcmark10) | [SMART](https://github.com/smartmontools/smartmontools) |
| --- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Coordinate and compare** |  |  |  |  |  |  |  |  |  |
| Coordinate multiple hosts | ✓ | · | · | ✓ | · | ✓ | ✓ | · | — |
| Check overlap across hosts | ✓ | · | · | · | · | · | · | · | — |
| Run several drives together | ✓ | · | · | · | · | · | · | · | — |
| Keep a record of each pass | ✓ | · | · | · | · | · | · | · | — |
| **Watch and diagnose** |  |  |  |  |  |  |  |  |  |
| Replay recorded drive activity | ✓ | · | · | · | · | · | · | · | — |
| Drive health or temperature | ✓ | · | · | · | · | · | · | · | ✓ |
| Flag a busy start on the result | ✓ | · | · | · | · | · | · | · | — |
| Filter hot samples in cache tests | ✓ | · | · | · | · | · | · | · | — |
| Ask a local model about a run | ◐ | · | · | · | · | · | · | · | · |
| **Build a workload** |  |  |  |  |  |  |  |  |  |
| Set block size and queue depth | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ | · | — |
| Mix reads and writes | ✓ | ✓ | ✓ | ✓ | · | ✓ | ✓ | · | — |
| Select direct or uncached I/O | ✓ | · | ✓ | ✓ | ✓ | · | ✓ | · | — |
| Check written data | ✓ | · | · | ✓ | ✓ | · | ✓ | · | — |
| Run from a command line | ✓ | · | ✓ | ✓ | · | ✓ | ✓ | ◐ | ✓ |
| Replay workload traces | ✓ | · | · | ✓ | · | · | · | ✓ | — |
| **Read the evidence** |  |  |  |  |  |  |  |  |  |
| Report latency or access time | ✓ | ✓ | ✓ | ✓ | · | ✓ | ✓ | ✓ | — |
| Show a latency distribution | ✓ | · | ✓ | ✓ | · | ✓ | ✓ | · | — |
| Warn about too few samples | ✓ | · | · | · | · | · | · | · | — |
| Export structured data | ✓ | · | ✓ | ✓ | · | ✓ | ✓ | ◐ | ✓ |
| Visualize results | ✓ | ✓ | · | ◐ | ✓ | ✓ | ◐ | ◐ | · |

### More MapIO features

- ✓ **Check overlap across hosts** — Compare start and end times from saved group members. Results flags incomplete runs, different workloads and misaligned windows.
- ✓ **Run several drives together** — On one computer, queue drives in turn or start them together. Each drive gets a linked result.
- ✓ **Keep a record of each pass** — Inspect rates in execution order. See which pass supplied the latency distribution and how much throughput varied.
- ✓ **Rank paths on a 3D file map** — Trace a busy folder back to individual files when the collector supplies paths.
- ✓ **Plot queue pressure against throughput** — The scatter plot separates read-heavy and write-heavy samples. Virtual drives use read share in place of physical queue depth.
- ✓ **Measure write speed after idle** — Drive Profile records how much data each recovery burst writes before the rate returns to the lower tier.
- ✓ **Sweep active address ranges** — The locality profile repeats random reads across growing regions at shallow and deep queue depths.
- ✓ **Map block size, depth and read share** — The drive map tests combinations of all three settings. Compare neighboring cells to locate the point where more work stops raising throughput.
- ✓ **Vary the flush interval** — Compare small writes with a flush after each operation or after a group of writes.
- ✓ **Model AI storage traffic** — Compare sequential model loading, sparse expert reads, checkpoint writes and KV cache spill patterns. These profiles measure storage traffic only.
- ✓ **Inspect the final partial time bin** — Native exports preserve operations, bytes and elapsed time left after the last complete bin.
- ✓ **Track steady state by round** — Inspect convergence and the measurement window in the PTS report. A completed procedure does not confer certification.
- ◐ **Compare disk and decompressed rates** — The optional DirectStorage path on Windows reports input, output and batch latency separately.

### Reading the checks

- **Replay recorded drive activity** — MapIO lets you return to a busy interval. Replaying an application trace to generate load is a different task.
- **Drive health or temperature** — MapIO and smartmontools depend on sensor support. PCMark lists hardware monitoring, which alone does not establish drive temperature coverage.
- **Flag a busy start on the result** — MapIO records competing load at startup. Check the run itself for later interference.
- **Filter hot samples in cache tests** — MapIO excludes hot samples from cache-drop detection. A decline in speed alone cannot identify the firmware decision.
- **Ask a local model about a run** — Cell needs a local model or provider. Review its suggestions before applying changes.
- **Set block size and queue depth** — ATTO documents queue depth in overlapped mode on Windows. The other controls vary by engine.
- **Mix reads and writes** — A mixed workload issues both kinds of request in one test. Separate read and write phases don’t qualify.
- **Select direct or uncached I/O** — The request bypasses software caching where supported. It cannot establish which requests reached flash.
- **Check written data** — Verification compares data or a known pattern. It does not validate a timing method.
- **Run from a command line** — PCMark automation depends on edition. smartctl reads drive health. It does not generate benchmark traffic.
- **Coordinate multiple hosts** — [MapIO group reads](GROUP-RUNS.md) use local discovery, a reviewed file target on each machine and a shared countdown. fio can use client/server mode. Iometer controls Dynamo workers and elbencho coordinates distributed jobs.
- **Replay workload traces** — MapIO and fio can replay recorded I/O. PCMark Storage uses its own application traces. The file formats and timings differ.
- **Report latency or access time** — CrystalDiskMark displays an average. PCMark Storage reports access time for trace workloads. Confirm the clock boundaries before comparing tools.
- **Show a latency distribution** — Includes histogram bins or percentiles. Iometer uses bins. MapIO identifies the pass behind its latency summary.
- **Warn about too few samples** — MapIO marks percentiles with too few completed operations. A high percentile from a short run can be unstable.
- **Export structured data** — Examples include MapIO CSV and JSON, DiskSpd XML, fio JSON, Iometer CSV and smartctl JSON. PCMark exports depend on edition.
- **Visualize results** — ATTO plots transfer size against rate. fio has plotting utilities and elbencho offers a separate chart tool. PCMark monitoring views vary by edition.

MapIO evidence includes the [validity flags](../src/benchValidity.ts), [drive profile](../src-tauri/src/bench/profile.rs), [saved-run analysis](../src/components/AnalysisView.tsx), [comparison order](../src/benchComparison.ts), [measurement windows](TIMING-CONTRACT.md) and [platform limits](PLATFORM-FEATURES.md).

## Versions and references

Release references checked in December 2026. Features are described from published documentation and source. A performance comparison needs a fresh [counterbalanced test](#compare-in-both-orders).

Features in the tables are built in unless marked **optional**. **Unknown** means the linked material did not establish that feature. **Outside scope** means a different kind of tool. Treat missing telemetry as unknown and log it separately when comparing workloads.

| Tool and release | Best fit and workload controls | Measurement and latency | Platform and terms |
| --- | --- | --- | --- |
| [MapIO 0.1.1 beta](TIMING-CONTRACT.md) | Relate desktop activity to a configurable file run. Set mix, size, workers, depth and pacing. | Counts completions within the window. Scheduled and submitted time can differ. Inspect the source pass for tails. | Windows x64, Linux amd64 · [MIT source](../LICENSE), separate component terms |
| [CrystalDiskMark 9.0.3](https://crystalmark.info/en/download/) | Quick desktop checks. [Change size, repetitions, queue and threads](https://crystalmark.info/en/software/crystaldiskmark/crystaldiskmark-main-window/). | Sequential, random and mixed tests. Average latency in µs cannot substitute for a percentile. | Windows · [MIT source](https://crystalmark.info/en/software/crystaldiskmark/crystaldiskmark-license/) |
| [DiskSpd 2.3](https://github.com/microsoft/diskspd/releases) | Script Windows tests with affinity, outstanding requests, access pattern and time spans. | [Warmup, duration, cooldown and optional latency statistics](https://github.com/microsoft/diskspd/wiki/Command-line-and-parameters). Check changed affinity defaults before reusing a baseline. | Windows · [MIT](https://github.com/microsoft/diskspd/blob/master/LICENSE) |
| [fio 3.43](https://github.com/axboe/fio/releases) | Compose jobs with engine, depth, rate, data pattern and verification options. | [Submission, completion and total latency](https://fio.readthedocs.io/en/latest/fio_doc.html) depend on engine. Check the achieved depth distribution. | Linux, Windows and others · [GPL](https://github.com/axboe/fio/blob/master/COPYING) |
| [ATTO Disk Benchmark 5.00.3 Windows / 1.01 macOS](https://www.atto.com/support/software-downloads/) | Sweep transfer sizes. The [Windows utilities manual](https://www.atto.com/wp-content/uploads/WebCollateral/manuals/ATTO_Utilities_IO_Manual.pdf) describes overlapped I/O and queue depth. | Compare read and write rates across sizes. Tail latency unknown. Windows options may differ on Mac. | Vendor download terms |
| [Iometer 1.1.0](https://sourceforge.net/projects/iometer/files/) | Preserve an existing [Dynamo worker and access specification](https://github.com/iometer-org/iometer/blob/7243b4da0fc108ea1297f3c1cde0d5e295c597a1/docs/Iometer.pdf). | Inspect worker results and average and maximum response time. Use the binned histogram to see the distribution. | Windows controller, platform-specific workers · [Intel Open Source License and GPLv2 listed](https://sourceforge.net/projects/iometer/) |
| [elbencho 3.4.3](https://github.com/breuner/elbencho/releases) | Coordinate clients across files, blocks or objects. | [Phase throughput, IOPS and latency](https://github.com/breuner/elbencho). Match phase boundaries before comparing with a trimmed interval. | Linux · [GPLv3](https://github.com/breuner/elbencho/blob/master/LICENSE) |
| [PCMark 10 2.3.2932](https://support.benchmarks.ul.com/support/solutions/articles/44002171607-pcmark-10-release-notes) | [Replay application traces](https://benchmarks.ul.com/pcmark10) with Full or Quick System Drive. | Compare the same trace suite and version. A suite score cannot answer a fixed-depth latency question. | Windows · commercial editions, check test entitlement |
| [smartmontools 7.5](https://github.com/smartmontools/smartmontools/releases) | Add drive health observations to a benchmark. | Workload generation and request timing outside scope. | [Linux, Windows, macOS and others · GPLv2](https://github.com/smartmontools/smartmontools) |

## What to keep with each result

| Tool | Cache and temperature | Repeatability and validity | Automation, reports and visualization |
| --- | --- | --- | --- |
| MapIO | Buffering and write-through settings. Profile tracks heat and sustained rate where sensors work. | Save passes, achieved concurrency and start-of-run load warnings. A warning cannot explain the cause. | CLI, JSON, CSV, Markdown and interactive replay. External engines and local assistant optional. |
| CrystalDiskMark | Record test data pattern and span. Temperature unknown. | Save the profile, run count and major version. [Data pattern can affect results](https://crystalmark.info/en/software/crystaldiskmark/). | Desktop results grid. Unattended workflow unknown. |
| DiskSpd | Software cache and write-through flags. Temperature unknown. | Archive XML profile, command, build and affinity. Check interval variation. | CLI, text and XML including interval IOPS when enabled. Plot separately. |
| fio | Direct I/O, sync modes and buffer controls. Temperature unknown here. | Save job files, engine, seed, logs and verification settings. Data verification alone cannot validate a timing comparison. | CLI, JSON, histograms and interval logs for plotting. |
| ATTO | Windows Direct I/O option. Temperature unknown. | Preserve size range, length and overlap mode. | Graph by transfer size. Unattended support unknown. |
| Iometer | Preserve the target type and data pattern. Temperature unknown. | Save the worker layout, ramp and access mix. Check every worker contributed. | Controller display, saved configuration and CSV. |
| elbencho | Direct I/O for applicable targets. Temperature unknown. | Record client count, phase, data variation and target type. | CLI, CSV and JSON. Optional elbencho-chart. |
| PCMark Storage | Trace-defined behavior. Per-request cache policy and temperature evidence unknown. | Keep edition, test name and build together. Full and Quick use different traces. | Results UI. Command-line automation depends on edition. |
| smartmontools | Supported devices expose temperature and health counters. | Timestamp before and after snapshots. Neither proves when throttling happened. | smartctl text and JSON, optional smartd monitoring. |

For repeatable comparisons, [match the workload and record uncertainty](FIRST-RUN.md#compare-two-results). A cache bypass request does not establish physical media access. Do not infer durability from a timer.

## Compare in both orders

Give each tool the same chance to run first and last. Compare one reference at a time, on one host and one target, within the same session. Use rate units consistently. The following protocol applies to throughput or IOPS only.

1. Repeat the same tool first (A/A) to estimate run-to-run variation. Keep these checks outside the comparison.
2. Let A be MapIO and B the reference. Run **AB, BA, BA, AB** as four adjacent pairs. Keep all eight pass records. Reverse the starting order for a second block. Rotate workload order and reverse it on the return block.
3. Allow at least 20 seconds of recovery before **every** pass. Require the final 10 consecutive one-second samples below 10% CPU, a CPU median below 8%, and background activity below both 10 MB/s and 200 IOPS. Extend the wait until all conditions hold. On an SSD, also match starting temperature, prior writes and free space. A quiet CPU cannot prove cache recovery.
4. Use the same number of workers, depth per worker, data pattern, access mix, test span, file layout, affinity and cache policy. Match the measured window, including ramp exclusion. Keep unmatched engines in separate results. For example, a whole-phase elbencho rate cannot substitute for a ramp-trimmed rate.
5. For each order separately, calculate the arithmetic mean of MapIO rates and the arithmetic mean of reference rates. Average the two order means with equal weight per tool. Report the relative difference as 100 × (MapIO mean / reference mean − 1). Show both order means, individual pairs and spread alongside that estimate. Never average already-rounded percentages.
6. Preserve incomplete or contaminated records and their reasons. Repeat the whole affected pair after recovery. Withhold the comparison if either order is missing or a disqualifying condition persists. If the direction changes with order, show that sensitivity. A small sample cannot establish general superiority.

Earlier historical medians are excluded from this protocol. A RAM-backed rehearsal can check orchestration, but cannot establish SSD performance.

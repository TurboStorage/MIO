# Repeat a read safely

The sample checks the file workflow. It uses buffered I/O and can measure memory cache. It cannot establish device speed.

With the packaged mapio-bench executable on PATH, save this as read.json. Use an existing, fully populated, disposable 16 MiB file called sample.bin in the working directory. The input path must be absolute. This shell example uses the current directory. In PowerShell replace "$PWD/sample.bin" with the full quoted Windows path.

~~~json
{
  "drive": "", "size_mb": 16, "secs": 1, "label": "Fixture read",
  "repeat": 1, "unbuffered": false, "write_through": false,
  "tests": [
    {"name":"4 KiB read","bs":4096,"qd":1,"threads":1,"seq":true,"read_pct":100,"ramp":0,"secs":1}
  ]
}
~~~

~~~sh
mapio-bench --version
mapio-bench --config read.json --existing-file "$PWD/sample.bin" --out result.json
~~~

Keep the existing-file switch. It selects a single input and overrides the drive field. Pick a fresh output name each time. Keep the input unchanged, check its hash before and after, and leave the quiet check enabled. The output and application state still write to disk.

## Compare two results

- Record OS, build, engine, firmware, filesystem, power mode, free space, temperature and prior writes. Keep the test span, block size, read mix, queue depth per worker, workers, affinity, cache flags, data pattern and file layout fixed.
- Repeat the same tool first to estimate variation. Rotate the tools, match ramp and measured duration, and allow the same recovery interval. Keep interrupted and flagged rounds visible. Report each pass, median and spread.
- Match completed I/O counts and achieved depth. A shallow achieved queue can limit throughput. A short run can leave too few observations for a tail percentile. Check the timestamp basis and [aggregation rules](TIMING-CONTRACT.md). The standard suite's median throughput and fastest-pass latency can come from different passes.
- Save the full JSON and pass CSV. Group Windows and Linux runs separately whenever the machines or backends differ. PTS procedure output does not establish full SNIA compliance.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Missing process activity | Check capture permissions and collector status. On Linux, verify group membership in a new login. File benchmarks can run without system capture. |
| Busy host | Stop unrelated traffic, wait and repeat. Keep the warning with the original run. |
| Results differ after a restart | Compare cache flags, file contents, power mode, starting temperature and competing traffic. |
| Canceled run or save warning | Wait for the worker to stop before disconnecting a device. Check free space, retain local data, restart and inspect saved runs for an interrupted or recovered entry. Never count an incomplete pass as a full run. |
| Missing temperatures | Sensor support and permissions vary. An unavailable reading is unknown, never zero. |
| Installer or desktop fails | Check architecture and dependencies. Preserve the exact message and package hash. Check the release notes for the tested systems, installation modes and accessibility coverage. |

The Linux package reuses the collector BPF object from an earlier tested package. See [release notes](https://github.com/TurboStorage/MIO/releases/tag/v0.1.1) for package-specific limits.

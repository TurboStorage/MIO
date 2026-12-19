# MapIO

MapIO is a desktop app for watching drive activity and running repeatable storage benchmarks. This repository contains a **beta candidate** for Windows and Linux.

![MapIO live view](docs/images/live.png)

## What you can do

- Watch live read and write rates, IOPS, queue depth, latency, active processes, and files where the platform collector supplies them. The drive views include a rolling activity scatter: throughput against queue depth or in-flight I/O, with read and write dominant samples distinguished by color. Virtual drives show throughput against read share because they have no physical queue-depth counter.
- Explore live and recorded activity in the drive, file, map, flow, memory, and GPU views. A 24-hour local history supports replay.
- Build file-based benchmark workloads with MapIO's native engine. Choose an engine first, then open only that engine's advanced options. External tools are optional reference runs and are labeled by their actual tool and version.
- Review pass-level throughput, latency tails, achieved outstanding I/O, validity flags, and time-series charts. Built-in Standard SSD suites use three passes and a median headline; affinity starts unpinned. A saved or custom profile can deliberately use other settings.
- Ask Cell, the local assistant, about the app and your selected result. The conversation shows sending, received, progress, completion, and errors. Cell's proposed actions require review in the app.

![Drive telemetry](docs/images/drives.png)

## Beta scope

| Platform | Current scope |
| --- | --- |
| Windows 10/11 x64 | Desktop GUI, ETW capture, native file benchmark engine, supported optional engines, and drive telemetry. Some capture features require Administrator rights. |
| Linux x64 | Desktop GUI and command-line benchmark engine with `io_uring` and fallback I/O. Collector and packaging depend on the host's kernel and installed libraries. |

The [platform overview](docs/PLATFORM-FEATURES.md) summarizes features and limits. A checked control or a passing unit test is not a published hardware performance result. Benchmark comparisons require matched targets, run settings, state, and timing bases.

## Safety and data

On Windows, choose **Continue without capture** to run file benchmarks or review saved results as a standard user. System-wide live tracing requires administrator rights. The machine-wide installer needs permission to install. Unsigned builds may trigger SmartScreen. If a release provides SHA-256 checksums, verify the download against them before opening it.

To reopen a Windows or Linux CLI result, go to **Results → Compare runs and imports** and select the JSON file. MapIO reads schema 3, format 2 as an unranked summary. It keeps the original file locally and does not replay the workload. Check labels, paths, device information and screenshots before sharing any export.

File benchmarks prepare a test file on the selected target and can write substantial data. Review the target, test size, write mix, and confirmation screen before starting. Raw-drive workflows have additional identity and system-drive checks; do not use them on a drive with data you need. Drive profiles write a large temporary file and have separate confirmation and wear guards.

Cell uses a locally configured model or local provider endpoint. It can download an optional model only when you choose to. Settings, benchmark results, and history stay in the app's local data directory. MapIO does not need an account or cloud service to benchmark.

## Build from source

Prerequisites: Node.js 20+, Rust 1.89 or newer, and platform build dependencies. Windows needs the MSVC build tools and WebView2. Linux GUI builds need GTK 3, WebKitGTK 4.1, D-Bus, and AppIndicator development packages.

```powershell
npm ci
npm run check
npm run build
cd src-tauri
cargo test --lib
cargo build --bin mapio-bench
```

Run the desktop app in development with `npm run tauri dev` from the repository root. On Windows, run `packaging\windows\build-installer.ps1 -SkipBundle` before GUI tests to stage the CLI. Put Git Bash first on PATH for the shell syntax checks. Use `packaging\windows\build-installer.ps1` for NSIS or `sh scripts/linux/build-collector-package.sh` for Debian packages. These scripts stage the intended binaries and remap local build paths. A direct Tauri build bypasses those steps. The installer does not contain the PawnIO driver installer; it includes two PawnIO modules.

### Optional PawnIO driver (Windows)

MapIO works without PawnIO. PawnIO lets MapIO read CPU and memory sensors. The installer has an unticked box, "Install PawnIO driver (optional: lets MapIO read CPU and memory sensors)", on the page after the files are installed. Ticking it downloads PawnIO 2.2.0 from its official GitHub release, checks the SHA-256 (`1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032`) and the namazso signature, and then runs it silently (`PawnIO_setup.exe -install -silent`, the switches listed in winget's `namazso.PawnIO` manifest). If the download or a check fails, nothing is run and the reason goes to `pawnio-install.log` in the install folder; the box needs internet access. The app's own "Enable DIMM temps" button does the same download and checks, into the app's data folder, and deletes the setup afterwards. Exit code 0 counts as installed; 3010 means installed and a restart is needed. Uninstalling MapIO does not remove PawnIO, because other tools share it. To add the driver later, run the MapIO installer again and tick the box, or install PawnIO from [pawnio.eu](https://pawnio.eu/) or with `winget install PawnIO`. On Linux there is no PawnIO; DIMM temperatures come from the kernel's SPD and hwmon interfaces (`linux_memory::read_dimm_temps_c`). The Linux command-line engine can be built without GUI libraries using `cargo build --no-default-features --bin mapio-bench` from `src-tauri`.

The app is at version `0.1.1`. MapIO source is available under the [MIT license](LICENSE). Bundled components retain their own terms in [third-party notices](THIRD_PARTY_NOTICES.md).

## Benchmark interpretation

Report each run's exact engine, version, target, workload, cache mode, affinity, pass count, and starting drive state. Compare tools in one session with interleaved order and an A/A noise check. Check that achieved I/O load matches the requested queue depth, and treat latency percentiles as tool timing unless their timestamp basis matches. Keep historical runs and different platforms in separate cohorts. The [timing contract](docs/TIMING-CONTRACT.md) describes the native engine's measurement boundaries and remaining proof gaps.

## Feedback

Open a GitHub issue with the MapIO version, OS, selected engine, steps to reproduce, and an error message or sanitized result. Remove drive serials, file paths, and personal data before attaching logs. Do not post a raw-drive write command as a suggested reproduction step.

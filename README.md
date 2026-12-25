# MapIO

**Watch drive activity, build a workload and check what the result actually measured.**

[![Beta 0.1.1](https://img.shields.io/badge/beta-0.1.1-137b74)](https://github.com/TurboStorage/MIO/releases/tag/v0.1.1)
![Platforms](https://img.shields.io/badge/Windows_x64_%7C_Linux_amd64-224155)
[![MIT](https://img.shields.io/badge/source-MIT-137b74)](LICENSE)

[Windows x64](https://github.com/TurboStorage/MIO/releases/download/v0.1.1/MapIO_0.1.1_x64-setup.exe) · [Linux amd64](https://github.com/TurboStorage/MIO/releases/download/v0.1.1/MapIO_0.1.1_amd64.deb) · [Checksums and release notes](https://github.com/TurboStorage/MIO/releases/tag/v0.1.1) · [Choose a tool](docs/COMPARISON.md)

![MapIO live view connecting drives, memory and active processes](docs/images/live.png)

Screenshots use example activity. Start in Live to find a busy interval. Replay it, then test a specific question in Benchmark. Keep the pass results alongside the chart so a short spike never has to stand in for the whole run.

## Install 0.1.1 beta

**0.1.1 was published again with fixes.** If you have the first 0.1.1, install this one over it. Settings and saved runs stay. The new build shows its version and build time under Settings, About. The first one has no About section.

Both packages are unsigned. Compare the complete SHA-256 with [SHA256SUMS](https://github.com/TurboStorage/MIO/releases/download/v0.1.1/SHA256SUMS) before opening either file. A match checks file integrity. It does not authenticate the publisher. Stop on a mismatch or if you cannot establish trust.

**Windows 10 or 11 x64** — In PowerShell, in the download folder, run

~~~powershell
Get-FileHash .\MapIO_0.1.1_x64-setup.exe -Algorithm SHA256
~~~

Open the installer after verification. Windows may report an unknown publisher. Leave PawnIO unchecked for a first benchmark. Choose **Continue without capture** to skip system tracing.

**Linux amd64** — On a Debian-based desktop with the required libraries, verify the package, then install it with apt.

~~~sh
sha256sum MapIO_0.1.1_amd64.deb
sudo apt install --reinstall ./MapIO_0.1.1_amd64.deb
~~~

Keep `--reinstall`: the first 0.1.1 has the same version number, and without it apt leaves the old program in place.

For collector access only, an administrator can run `sudo usermod -aG mapio "$USER"` from the intended user's shell. Sign out and back in, then check `id -nG`. Grant this access only to users trusted to observe system activity.

## Coordinate a group read

In Benchmark, review a file-read profile and choose **Host a group**. On another computer, select the same profile and ask Cell to **find a host**. Compare the codes, choose a local target and confirm on each screen. Analysis shows the gap between the reported measurement windows. [Group setup, limits and per-pass exports](docs/GROUP-RUNS.md).

## First file benchmark

1. Use a disposable, backed-up volume with space for the test file. Leave raw mode, preconditioning and TRIM off. Even a read test may write a file during setup.
2. In **Benchmark**, choose a file target and the native engine. Use a single short sequential read with one thread and one outstanding request.
3. In **Review & Start**, confirm the volume, file size, duration and estimated writes. Cancel if any are unexpected. Avoid drive profiling for this check.
4. Open the saved result. Check background load and completed operations before reading the latency tail. Export JSON for later analysis and redact identifiers before sharing.

![Benchmark setup with target and workload choices](docs/images/benchmark.png)

[CLI example and repeatability checklist](docs/FIRST-RUN.md) · [Timing contract](docs/TIMING-CONTRACT.md) · [Report a security concern](SECURITY.md)

## What you can do

- Watch live read and write rates, IOPS, queue depth, latency, active processes, and files where the platform collector supplies them. The drive views include a rolling activity scatter: throughput against queue depth or in-flight I/O, with read and write dominant samples distinguished by color. Virtual drives show throughput against read share because they have no physical queue-depth counter.
- Explore live and recorded activity in the drive, file, map, flow, memory, and GPU views. A 24-hour local history supports replay.
- Build file-based benchmark workloads with MapIO's native engine. Choose an engine first, then open only that engine's advanced options. External tools are optional reference runs and are labeled by their actual tool and version.
- Review pass-level throughput, latency tails, achieved outstanding I/O, validity flags, and time-series charts. Built-in Standard SSD suites use three passes and a median headline; affinity starts unpinned. A saved or custom profile can deliberately use other settings.
- Ask **Cell**, the built-in AI assistant, about MapIO, your drives, or your selected result. Connect **local** models (auto-downloaded `llama-server` + GGUF, or detected Ollama / LM Studio / Jan / LocalAI / vLLM / GPT4All) or **cloud** providers (**OpenAI / ChatGPT**, **Anthropic / Claude**, **xAI / Grok**, **Google / Gemini**, or any custom OpenAI-compatible API with keys stored in your OS keychain). Cell's settings auto-save, it sees your live formatted and physical drives, and any proposed actions require review in the app.

![Drive telemetry](docs/images/drives.png)

![Saved run with a time series in the analysis view](docs/images/results.png)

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

Cell supports both **local** and **cloud** model connections:
- **Local:** Auto-downloads `llama-server` alongside curated starter GGUFs (`Qwen3-1.7B`, `Qwen3-8B`) or custom Hugging Face GGUF URLs (with cancel and automatic `.partial` cleanup), native file pickers, and auto-detection for Ollama, LM Studio, Jan, LocalAI, vLLM, GPT4All, and local GGUF folders.
- **Cloud (optional):** Connect OpenAI (ChatGPT), Anthropic (Claude), xAI (Grok), Google (Gemini), or a custom OpenAI-compatible endpoint. API keys are stored in your OS keychain (Windows Credential Manager / Linux Secret Service) with environment-variable fallback (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `XAI_API_KEY`, `GEMINI_API_KEY`). Cloud requests never block local disk benchmarks.

Settings, benchmark results, and history stay in the app's local data directory. MapIO does not need an account or cloud service to benchmark.

### Drive Prep (Windows & Linux + CLI)
In **Benchmark → Build & Run**, toggle **Raw disk** to view physical disks color-coded right beneath formatted volumes (**Red** = OS/system/paging, **Yellow** = formatted data, **Green** = RAW/unformatted). Selecting a physical disk reveals the **Drive Prep** panel to **Initialize GPT & Format** (`NTFS` / `exFAT` / `FAT32` on Windows; `ext4` / `exFAT` / `FAT32` / `NTFS` on Linux) or **Make RAW (Clean disk)**, guarded by boot/system/paging refusal, exact serial verification, and the `ERASE` + slider confirmation lock. Windows CLI parity is available via `mapio-bench drive-prep <clean|format> --disk N --serial <serial> --confirm ERASE`.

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

## Consumer writes and recovery

In the benchmark editor, open **Consumer workload builder** or start with **Consumer file transfer** (4 GiB, sequential 1 MiB, one worker, QD1). The builder replaces the current profile. Save your edits first. The consumer workloads are synthetic. Rates use decimal MB/s and transfer sizes use MiB. Each worker has its own queue. Use **Edit streams** to adjust independent reads, writes and rate caps. Save these profiles as MapIO JSON.

Use **Recovery** for fixed amounts of pressure and QD1 probes. Enter a cache size measured on the same drive at the same fill level. Repeating pressure before each probe controls the preceding byte count. Chained probes also reflect earlier probes. Gaps start after the previous phase. File TRIM steps require individual opt-in and cannot target a raw disk. The builder's planning limit excludes preparation and later profile changes.

**Drive Profile** can write the entire free space repeatedly. Check the maximum planned bytes before confirming. For a consumer run choose QD1, select a recovery schedule and set a write limit. Full-pass mode keeps writing after a slowdown until the pass ends before the next idle interval. The read probe stops before recovery begins. A measured throughput drop is indirect evidence of cache behavior. Inspect heat, target activity and run flags.

### Encryption performance

Choose **Workloads → Host encryption and SSD writes** or choose **Encryption** in the consumer builder. The native file engine compares a plain control before and after five host-side transforms. AES-XTS uses 4 KiB data units and two AES keys of the selected length. AES-GCM and ChaCha20-Poly1305 use one record per request with a 12-byte nonce and 16-byte authentication tag. The records are disposable and the keys are discarded. This benchmark cannot encrypt user files or unlock drives.

Use the same request size, access order, occupancy and power settings for each comparison. Payload MB/s excludes the record overhead. Cipher MB/s measures the transform alone using the same request buffers. Write latency starts after the transform. A negative loss can occur when the control is noisy. Check the control drift, variability and validity flags before interpreting a difference. BitLocker or LUKS on the target remains in effect on every row. This is a serial QD1 software pipeline, not a measurement of inline SSD encryption.

### Consumer study tools

Use **Rate search** to test a list of offered rates. A passing level is specific to the test duration. The shared depth setting caps outstanding requests dynamically, while equal split fixes a per-worker allowance. Byte and time flush intervals are evaluated after write completions on the blocking path. The five recorded stall thresholds use exact per-request counts and summed latency. Other thresholds show histogram bounds.

The offline study tool consumes a JSON array of one-second samples (`r_bps`, `w_bps`, `r_iops`, `w_iops`, `qd_avg`, `seq_pct`) or a QD1 Drive Profile report. It emits JSON profiles for review without starting any I/O. Sampled replay approximates activity and does not reproduce exact offsets. Separate recovery profiles use the same rest and stress amount. Match occupancy and temperature, then verify depletion independently in each stress trace. The files are never overwritten.

```sh
node --import ./scripts/checks/tsResolve.mjs scripts/consumer-study.mjs samples capture.json output-directory
node --import ./scripts/checks/tsResolve.mjs scripts/consumer-study.mjs recovery profile.json output-directory
```

## SNIA SSS PTS 2.0.2

Select a PTS preset and choose Client or Enterprise. **Strict PTS preflight** resets custom timing and range changes and requires a separately confirmed raw target. **A raw PTS run erases the drive.** Use an expendable, isolated device. A file rehearsal must use custom mode. Strict preflight checks the proposed matrix, logical sectors and cache state. Client DIRTH switches the volatile cache off for its sweep. MapIO attempts to restore the original setting on exit. Check the setting after errors or interruption.

Enter the section 5 information before running. Operator information is saved in profiles and reports. Inspect the recorded departures, missing cells, steady-state evidence and test-specific plots against the [specification](https://www.snia.org/sites/default/files/2025-02/SNIA-SSS-PTS-2.0.2.pdf) before publication. Strict preflight alone cannot establish full report compliance.

For an offline evidence checklist, run `node scripts/pts-evidence.mjs run.json`. Multiple saved run paths are accepted. The process returns status 1 for missing required evidence or recorded departures. A zero exit status still requires manual review of the system, plots, and publication requirements.

## Benchmark interpretation

Report each run's exact engine, version, target, workload, cache mode, affinity, pass count, and starting drive state. Compare tools in one session with interleaved order and an A/A noise check. Check that achieved I/O load matches the requested queue depth, and treat latency percentiles as tool timing unless their timestamp basis matches. Keep historical runs and different platforms in separate cohorts. The [timing contract](docs/TIMING-CONTRACT.md) describes the native engine's measurement boundaries and remaining proof gaps.

## Feedback

Open a GitHub issue with the MapIO version, OS, selected engine, steps to reproduce, and an error message or sanitized result. Remove drive serials, file paths, and personal data before attaching logs. Do not post a raw-drive write command as a suggested reproduction step.

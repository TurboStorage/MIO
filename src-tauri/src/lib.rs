/// Canonical application identifier matching `tauri.conf.json` (`identifier`) for `%LOCALAPPDATA%` paths.
pub(crate) const APP_ID: &str = "com.eyesonflash.mapio";

pub mod bench;
pub mod cell;
pub mod parity_stats;
pub mod ref_engines;
pub(crate) mod target_identity;
mod validity;
mod bench_fixture;
mod assistant_store;
#[cfg(any(feature = "gui", test))]
mod assistant_runtime;
#[cfg(all(windows, feature = "gui"))]
mod assistant_process_windows;
#[cfg(all(target_os = "linux", feature = "gui"))]
mod assistant_process_linux;
#[cfg(any(feature = "gui", test))]
mod assistant_interlock;
#[cfg(feature = "gui")]
mod drive_prep;
#[cfg(feature = "gui")]
mod assistant_service;
#[cfg(feature = "gui")]
mod assistant_window;
#[cfg(feature = "gui")]
mod assistant_engine;
#[cfg(any(feature = "gui", test))]
mod assistant_external;
#[cfg(any(feature = "gui", test))]
mod assistant_proposals;
#[cfg(any(feature = "gui", test))]
mod local_fixture;
#[cfg(all(test, feature = "gui", windows))]
mod assistant_eval;
#[cfg(all(windows, feature = "dstorage"))]
pub mod dstorage;
pub mod probe;
pub mod bench_group;
pub mod phases;
pub mod drive_query;
#[cfg(any(feature = "gui", test))]
mod drive_stack;
pub mod drive_state;
pub mod drive_temp;
pub mod drive_thermal;
pub mod link_ceiling;
pub mod quiet;
#[cfg(any(feature = "gui", all(unix, test)))]
#[cfg_attr(not(windows), allow(dead_code))] // Linux has no once-a-second memory and graphics reading to judge alerts on
mod background;
#[cfg(all(windows, feature = "gui"))]
mod nvml;
#[cfg(all(windows, feature = "gui"))]
mod proc_table;
pub mod redact;
// Std-only modules not wired into the engine or UI yet.
#[allow(dead_code)]
mod bench_store;
#[allow(dead_code)]
mod history_io;
pub use history_io::save_atomic as save_atomic_text;
#[allow(dead_code)]
pub mod manifest;
mod precondition;
#[allow(dead_code)]
mod stats;
pub mod bench_schema;
pub mod nvme_smart;
#[cfg(windows)]
pub mod win_smart;
#[cfg(target_os = "linux")]
pub mod linux_smart;
pub mod pts;
#[cfg(all(feature = "gui", any(windows, target_os = "linux")))]
mod export_save;
pub mod purge;
#[cfg(any(feature = "gui", test))]
mod paths;
pub mod disk_buckets;
#[cfg(any(feature = "gui", test))]
mod disk_types;
#[cfg(any(feature = "gui", unix))]
mod capture_types;
#[cfg(all(target_os = "linux", any(feature = "gui", test)))]
mod linux_memory;
// The parsers and rate math are plain text and arithmetic: built and tested on both OSes (1:1 parity twin).
#[cfg(any(all(target_os = "linux", any(feature = "gui", test)), test))]
mod linux_disk;
#[cfg(all(target_os = "linux", any(feature = "gui", test)))]
mod linux_gpu;
#[cfg(any(target_os = "linux", test))]
pub mod blk_trace;
#[cfg(target_os = "linux")]
pub mod linux_blk_trace;
#[cfg(target_os = "linux")]
pub mod linux_collector_protocol;
#[cfg(target_os = "linux")]
pub mod linux_collector_core;
#[cfg(target_os = "linux")]
pub mod linux_collector;
#[cfg(target_os = "linux")]
pub mod linux_fanotify;
#[cfg(target_os = "linux")]
pub mod linux_pause;
#[cfg(target_os = "linux")]
pub mod linux_procinfo;
#[cfg(target_os = "linux")]
pub mod linux_collector_kill;
#[cfg(all(target_os = "linux", any(feature = "gui", test)))]
mod linux_capture;
#[cfg(all(target_os = "linux", any(feature = "gui", test)))]
mod linux_desktop;
#[cfg(all(target_os = "linux", any(feature = "gui", test)))]
mod linux_process;
#[cfg(any(feature = "gui", test))]
mod linux_display;
#[cfg(all(target_os = "linux", any(feature = "gui", test)))]
mod linux_tuning;
mod linux_autostart;
#[cfg(all(windows, feature = "gui"))]
mod win_autostart;
pub mod ui_cmd;
#[cfg(all(windows, feature = "gui"))]
mod capture;
#[cfg(any(all(windows, feature = "gui"), test))]
mod name_map;
// Every build: history.rs uses its free-space margin on Windows too; the frame spill itself is used by the Linux collector.
#[allow(dead_code)]
mod spill;
#[cfg(any(feature = "gui", test))]
#[cfg(all(windows, feature = "gui"))]
pub(crate) mod disk;
#[cfg(windows)]
pub(crate) mod disk_identity;
#[cfg(any(feature = "gui", all(unix, test)))]
mod engine;
#[cfg(any(feature = "gui", all(unix, test)))]
mod fstree;
#[cfg(windows)]
mod handles;
#[cfg(any(feature = "gui", all(unix, test)))]
mod history;
#[cfg(any(feature = "gui", unix))]
mod model;
#[cfg(windows)]
mod admin_dir;
#[cfg(all(windows, feature = "gui"))]
mod pawnio_ram;
#[cfg(all(windows, feature = "gui"))]
mod rundown;
#[cfg(any(feature = "gui", all(unix, test)))]
mod settings;
mod sys_cpu;
#[cfg(all(windows, feature = "gui"))]
mod sysmon;
#[cfg(all(windows, feature = "gui"))]
mod tuning;
#[cfg(all(windows, feature = "gui"))]
mod winapi;
mod proc_limit;

#[cfg(all(windows, feature = "gui"))]
mod gui_app {
    use super::*;
    use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_notification::NotificationExt;

use capture::{Capture, Counters, ProcMap};
use engine::State as Engine;
use settings::{Settings, ViewFilters};

#[derive(Serialize, Clone)]
struct Status {
    display_mode: bool,
    rotation_secs: u64,
    start_view: Option<String>,
    elevated: bool,
    capturing: bool,
    error: Option<String>,
    /// True while a benchmark runs: capture is stopped so it cannot disturb the measurement.
    paused: bool,
    db: String,
    /// How settings.json was found at startup (ok / missing / recovered with the bad file kept / unreadable).
    settings: settings::SettingsLoad,
    /// Why the start-at-sign-in task is unsafe to keep (its program is in a folder non-administrators can change).
    autostart_warning: Option<String>,
}

struct Ctx {
    engine: Arc<Mutex<Engine>>,
    counters: Arc<Counters>,
    capture: Mutex<Option<Capture>>,
    status: Mutex<Status>,
    db: PathBuf,
    settings_path: PathBuf,
    icons: Mutex<HashMap<String, Option<String>>>,
    procs: ProcMap,
    bench_stop: Mutex<Option<Arc<std::sync::atomic::AtomicBool>>>,
    /// Sender the capture session feeds; kept so capture can be restarted after a benchmark.
    capture_tx: crossbeam_channel::Sender<capture::RawEv>,
    bench_path: PathBuf,
    /// The history writer's state (ok / pruned / recovered / off, size, cap).
    history: history::SharedHistoryState,
    history_tx: history::HistTx,
    /// Why settings must not be saved (the file could not be read, or a bad file could not be kept aside): saving
    /// would overwrite the user's real settings with defaults. None = saving is allowed.
    settings_block: Option<String>,
    /// False when the data folder is a link: benchmark history and saved drive profiles are not written (see
    /// `bench::profile_run::start_refusal`).
    history_allowed: bool,
}

#[tauri::command]
fn status(ctx: State<'_, Ctx>) -> Status {
    ctx.status.lock().clone()
}

/// Whether the start-at-sign-in task exists and starts this program (see win_autostart.rs).
#[tauri::command]
fn display_autostart_get() -> Result<bool, String> {
    crate::win_autostart::is_enabled()
}

/// Creates or removes the sign-in task for this program and returns the state now in Task Scheduler.
#[tauri::command]
fn display_autostart_set(enabled: bool) -> Result<bool, String> {
    crate::win_autostart::set_enabled(&crate::win_autostart::program_path()?, enabled)?;
    crate::win_autostart::is_enabled()
}

/// Capture and disk-session counters for the health strip (monotone; the UI computes rates between polls).
#[derive(Serialize)]
struct HealthCounters {
    capturing: bool,
    events: u64,
    dropped: u64,
    unresolved: u64,
    /// Disk completions too late for their second (None when the disk session is not running).
    late_drops: Option<u64>,
    /// ETW buffers lost: not read yet (no source in ferrisetw 1.2 without a new windows-crate feature), always None.
    etw_lost: Option<u64>,
    /// Explicit Linux event coverage for the installed collector producer. Absent on Windows.
    #[serde(skip_serializing_if = "Option::is_none")]
    collector_coverage: Option<crate::capture_types::ProducerCoverage>,
}

#[tauri::command]
fn health(ctx: State<'_, Ctx>) -> HealthCounters {
    use std::sync::atomic::Ordering::Relaxed;
    let late_drops = ctx.capture.lock().as_ref().and_then(|c| c.disks()).map(|a| a.late_drops());
    HealthCounters {
        capturing: ctx.status.lock().capturing,
        events: ctx.counters.events.load(Relaxed),
        dropped: ctx.counters.dropped.load(Relaxed),
        unresolved: ctx.counters.unresolved.load(Relaxed),
        late_drops,
        etw_lost: None,
        #[cfg(target_os = "linux")]
        collector_coverage: Some(crate::capture_types::ProducerCoverage::bpftrace_legacy()),
        #[cfg(not(target_os = "linux"))]
        collector_coverage: None,
    }
}

/// Appends one line from the UI to ui.log next to history.db (kept under 1 MB).
#[tauri::command]
fn ui_log(ctx: State<'_, Ctx>, line: String) {
    let Some(dir) = ctx.db.parent() else { return };
    app_log(dir, &line);
}

/// Appends one line to ui.log in the data folder (rotated at 1 MB): the app log the UI and the backend share.
fn app_log(dir: &std::path::Path, line: &str) {
    settings::append_app_log(dir, line);
}

#[tauri::command]
fn set_scope(ctx: State<'_, Ctx>, scope: String) {
    ctx.engine.lock().view.scope = engine::Scope::parse(&scope);
}

#[tauri::command]
fn children(ctx: State<'_, Ctx>, path: String) -> Vec<model::ChildInfo> {
    ctx.engine.lock().children(&path)
}

#[derive(Serialize)]
struct DriveRow {
    d: String,
    label: String,
    total: u64,
    free: u64,
    removable: bool,
    virtual_mount: bool,
    iface: String,
    link: String,
}

#[tauri::command]
async fn drives() -> Vec<DriveRow> {
    if local_fixture::enabled() {
        return local_fixture::synthetic_drive_row().ok().flatten().map(|(d, label, total, free)| vec![DriveRow {
            d, label, total, free, removable: false, virtual_mount: true, iface: "fixture".into(), link: String::new()
        }]).unwrap_or_default();
    }
    tauri::async_runtime::spawn_blocking(|| {
        winapi::drives()
            .into_iter()
            .map(|d| DriveRow { d: d.d, label: d.label, total: d.total, free: d.free, removable: d.removable, virtual_mount: d.virtual_mount, iface: d.iface, link: d.link })
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn rankings(ctx: State<'_, Ctx>, scope: String, kind: String, focus: String, n: Option<usize>) -> Result<engine::Rankings, String> {
    let sc = engine::Scope::parse(&scope);
    let now_s = engine::now_ms() / 1000;
    let (since, settings, view, live) = {
        let e = ctx.engine.lock();
        let since = e.session_since();
        let (from, to) = sc.window(now_s, since);
        let span = (to - from).max(1);
        let prev_from = from.saturating_sub(span);
        (since, e.settings.clone(), e.view_filters.clone(), e.snapshot_live(prev_from, to))
    };
    let db = ctx.db.clone();
    let k = kind.clone();
    let mut r = tauri::async_runtime::spawn_blocking(move || engine::rankings(&db, sc, since, &k, &focus, n.unwrap_or(25), &settings, &view, &live))
        .await
        .map_err(|e| e.to_string())??;
    // Speed right now from the live tree.
    let e = ctx.engine.lock();
    for row in &mut r.rows {
        let (hr, hw) = if kind == "procs" { e.live_rate_proc(&row.k) } else { e.live_rate_path(&row.k) };
        row.hr = hr;
        row.hw = hw;
    }
    Ok(r)
}

#[tauri::command]
async fn rankings_all(ctx: State<'_, Ctx>, scope: String, focus: String, n: Option<usize>) -> Result<engine::AllRankings, String> {
    let sc = engine::Scope::parse(&scope);
    let now_s = engine::now_ms() / 1000;
    let (since, settings, view, live) = {
        let e = ctx.engine.lock();
        let since = e.session_since();
        let (from, to) = sc.window(now_s, since);
        let span = (to - from).max(1);
        let prev_from = from.saturating_sub(span);
        (since, e.settings.clone(), e.view_filters.clone(), e.snapshot_live(prev_from, to))
    };
    let db = ctx.db.clone();
    let mut all = tauri::async_runtime::spawn_blocking(move || engine::rankings_all(&db, sc, since, &focus, n.unwrap_or(25), &settings, &view, &live))
        .await
        .map_err(|e| e.to_string())??;
    let e = ctx.engine.lock();
    for row in &mut all.folders.rows {
        let (hr, hw) = e.live_rate_path(&row.k);
        row.hr = hr;
        row.hw = hw;
    }
    for row in &mut all.files.rows {
        let (hr, hw) = e.live_rate_path(&row.k);
        row.hr = hr;
        row.hw = hw;
    }
    for row in &mut all.procs.rows {
        let (hr, hw) = e.live_rate_proc(&row.k);
        row.hr = hr;
        row.hw = hw;
    }
    for row in &mut all.drives.rows {
        let (hr, hw) = e.live_rate_path(&row.k);
        row.hr = hr;
        row.hw = hw;
    }
    Ok(all)
}

/// Stop capture and mark the app quiet for the length of a benchmark.
fn quiet_start(ctx: &Ctx) {
    quiet::set(true);
    *ctx.capture.lock() = None; // dropping the session stops the ETW trace
    let mut st = ctx.status.lock();
    st.capturing = false;
    st.paused = true;
    st.error = None;
}

/// Ends the pause when dropped (normal end, error, or a panic in the benchmark thread) and restarts capture.
struct QuietGuard(AppHandle);
impl Drop for QuietGuard {
    fn drop(&mut self) {
        let ctx = self.0.state::<Ctx>();
        quiet::set(false);
        ctx.status.lock().paused = false;
        start_capture(&ctx, ctx.capture_tx.clone());
    }
}

/// Writes the offline-restore failures that were queued while a benchmark ran (a panic's unwind, a marker that could not
/// be removed) to the app log when the benchmark thread ends, however it ends.
struct DrainOfflineFailures(Option<PathBuf>);
impl Drop for DrainOfflineFailures {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            for l in bench::offline::drain_failures() {
                app_log(dir, &format!("offline restore: {l}"));
            }
        }
    }
}

/// `mapio.exe --run-config <file.json>`: a run set up ahead of time (the same JSON the Benchmark view sends, as
/// mapio-bench --config takes it). The app opens on Benchmark and starts it there with the normal progress and
/// report. The file is the approved test: it carries its own serial confirmation (checked by the engine's raw gate,
/// as for any run) and may set dev_skip_quiet_gate (PTS runs); there is no typing step. Handed out once.
#[tauri::command]
fn bench_launch_config() -> Result<Option<serde_json::Value>, String> {
    bench::take_launch_config()
}

#[tauri::command]
fn bench_engine_status(tool_paths: std::collections::BTreeMap<String, String>) -> Vec<bench::EngineStatus> { bench::engine_status(&tool_paths) }

#[tauri::command]
fn bench_physical_cores() -> usize { bench::physical_core_count() }

#[tauri::command]
fn bench_is_win11_plus() -> bool { bench::is_win11_plus() }

/// Read-only identity of a physical drive number for the raw-target lock (model, serial, size). Opens nothing for writing.
#[tauri::command]
fn bench_raw_identity(disk_number: u32) -> Result<bench::RawIdentity, String> { bench::raw_identity(disk_number) }

/// Read-only list of all physical disks (\\.\PhysicalDrive0..31) with their link and driver, independent of live ETW
/// capture, so it also works without administrator rights.
#[tauri::command]
async fn physical_disks() -> Vec<disk::DiskId> {
    if local_fixture::enabled() {
        return Vec::new();
    }
    tauri::async_runtime::spawn_blocking(disk::identify).await.unwrap_or_default()
}

/// The filter drivers, host memory and links of one drive (its number), for its details. Reads only.
#[tauri::command]
async fn drive_stack(app: AppHandle, target: String, model: String, serial: String) -> Result<drive_stack::DriveStack, String> {
    if local_fixture::enabled() {
        return Err("Test data has no drive to read.".into());
    }
    let expected = drive_stack::Expected { model, serial };
    // A run that kept live tracking on is a running benchmark too.
    let running = move || quiet::active() || app.state::<Ctx>().bench_stop.lock().as_ref().is_some_and(bench::benchmark_worker_active);
    tauri::async_runtime::spawn_blocking(move || drive_stack::read(&target, &expected, &running)).await.map_err(|e| e.to_string())?
}

/// The reviewer methods (what each copies and what it differs in). Lists only; starts nothing.
#[tauri::command]
fn bench_methods() -> Vec<bench::method::MethodInfo> { bench::method::methods() }

/// The run config a reviewer method builds for a drive, span and profile. Builds only; starts nothing.
#[tauri::command]
fn bench_method_config(id: String, drive: String, size_mb: u64, profile: String) -> Result<bench::BenchConfig, String> {
    bench::method::method_config(&id, &drive, size_mb, &profile)
}

/// The opt-in TRIM-effect check (bench::trim_effect), run from the app's panel. The check is blocking I/O, so it runs off the
/// async runtime. Nothing starts it but this command, which the panel calls only on an explicit Run.
#[tauri::command]
async fn bench_trim_effect(folder: String, size_bytes: u64, delay_s: Option<u64>) -> Result<bench::trim_effect::TrimEffectResult, String> {
    let plan = bench::trim_effect::plan(size_bytes, delay_s)?;
    tauri::async_runtime::spawn_blocking(move || {
        let stop = std::sync::atomic::AtomicBool::new(false);
        bench::trim_effect::run_trim_effect(std::path::Path::new(&folder), &plan, &stop)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn bench_install_tool(ctx: State<'_, Ctx>, tool: String, accept_license: bool) -> Result<bench::tool_installer::InstallResult, String> {
    let root = ctx.bench_path.parent().ok_or_else(|| "App data folder is unavailable.".to_string())?.to_path_buf();
    tauri::async_runtime::spawn_blocking(move || bench::tool_installer::install_tool(&root, &tool, accept_license))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn bench_start(app: AppHandle, ctx: State<'_, Ctx>, mut config: bench::BenchConfig, reviewed_profile: Option<serde_json::Value>) -> Result<(), String> {
    if local_fixture::enabled() { return start_fixture_bench(app, ctx, config).await; }
    bench::validate_expected_target_identity(&config)?;
    assistant_proposals::reviewed_start_profile(config.expected_target_identity.is_some(), reviewed_profile.as_ref())?;
    let assistant = app.state::<assistant_service::AssistantService>().inner().clone();
    let lease = tauri::async_runtime::spawn_blocking(move || assistant.reserve_benchmark()).await.map_err(|e| e.to_string())??;
    config.telemetry_dir = bench_store::telemetry_dir(&ctx.bench_path);
    let mut g = ctx.bench_stop.lock();
    if let Some(s) = g.as_ref() {
        if bench::benchmark_worker_active(s) {
            return Err("A benchmark is already running.".into());
        }
    }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *g = Some(stop.clone());
    // Live tracking is paused for the run unless the user chose to keep it (recorded in the run).
    let quiet = if config.tracking_active { None } else { quiet_start(&ctx); Some(QuietGuard(app.clone())) };
    let path = ctx.bench_path.clone();
    // Every failed request of the run is logged in a file next to the saved results (never capped).
    config.error_log_dir = path.parent().map(std::path::Path::to_path_buf);
    // Trace names in the config are names inside this folder (`traces` beside the data file); a config cannot set it.
    config.trace_dir = bench::trace_path::gui_trace_dir(&path);
    std::thread::Builder::new()
        .name("mapio-bench".into())
        .spawn(move || {
            let _lease = lease;
            let _quiet = quiet;
            let log_dir = path.parent().map(std::path::Path::to_path_buf);
            let _drain = DrainOfflineFailures(log_dir);
            let recorder = bench_store::Recorder::new(path.parent().unwrap_or(std::path::Path::new(".")));
            bench::run(config, stop, move |mut ev| {
                if let Err(e) = recorder.on_event(&ev) {
                    let _ = app.emit("bench-save-error", &e);
                    let _ = app.notification().builder().title("MapIO history").body(format!("Cannot save benchmark: {e}")).show();
                    bench_store::attach_save_fault(&mut ev, &e);
                }
                let _ = app.emit("bench", ev);
            });
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(feature = "gui")]
async fn start_fixture_bench(app: AppHandle, ctx: State<'_, Ctx>, config: bench::BenchConfig) -> Result<(), String> {
    let target = local_fixture::target_path()?.ok_or("Fixture target is unavailable")?;
    let target = target.to_string_lossy().into_owned();
    if matches!(config.target.as_ref(), Some(bench::BenchTarget::Physical { .. })) || config.drive != target ||
        config.target.as_ref().is_some_and(|t| !matches!(t, bench::BenchTarget::File { drive } if drive == &target)) ||
        config.expected_target_identity.as_deref() != local_fixture::target_identity(&target).as_deref() {
        return Err("Fixture mode accepts only its synthetic file target and reviewed identity".into());
    }
    let assistant = app.state::<assistant_service::AssistantService>().inner().clone();
    let lease = tauri::async_runtime::spawn_blocking(move || assistant.reserve_benchmark()).await.map_err(|e| e.to_string())??;
    let mut running = ctx.bench_stop.lock();
    if running.as_ref().is_some_and(bench::benchmark_worker_active) { return Err("A benchmark is already running.".into()); }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *running = Some(stop.clone());
    let path = ctx.bench_path.clone();
    std::thread::Builder::new().name("mapio-fixture-bench".into()).spawn(move || {
        let _lease = lease;
        let recorder = bench_store::Recorder::new(path.parent().unwrap_or(std::path::Path::new(".")));
        bench_fixture::run_job(stop, bench_fixture::Outcome::Complete, move |mut event| {
            if let Err(e) = recorder.on_event(&event) {
                let _ = app.emit("bench-save-error", &e);
                let _ = app.notification().builder().title("MapIO history").body(format!("Cannot save benchmark: {e}")).show();
                bench_store::attach_save_fault(&mut event, &e);
            }
            let _ = app.emit("bench", event);
        });
    }).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
fn drive_profile_plan(target: String, fills: u8, recovery: Option<bool>, raw: Option<bench::profile::RawTargetCfg>, settings: Option<bench::profile_run::DriveProfileSettings>) -> Result<bench::profile::Plan, String> {
    let settings = settings.unwrap_or_default();
    match raw {
        Some(r) => bench::profile_run::plan_for_raw(r, fills, recovery.unwrap_or(false), &settings),
        None => bench::profile_run::plan_for(&target, fills, recovery.unwrap_or(false), &settings),
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
async fn drive_profile_start(app: AppHandle, ctx: State<'_, Ctx>, target: String, fills: u8, recovery: Option<bool>, settings: Option<bench::profile_run::DriveProfileSettings>, qd1_probe: Option<bool>, power_log: Option<String>, raw: Option<bench::profile::RawTargetCfg>, start_state: Option<String>, confirmed: bool, token: Option<String>) -> Result<(), String> {
    let settings = settings.unwrap_or_default();
    let running = ctx.bench_stop.lock().as_ref().is_some_and(bench::benchmark_worker_active);
    if let Some(why) = bench::profile_run::start_refusal(ctx.history_allowed, confirmed, token.as_deref(), running) { return Err(why); }
    let assistant = app.state::<assistant_service::AssistantService>().inner().clone();
    let lease = tauri::async_runtime::spawn_blocking(move || assistant.reserve_benchmark()).await.map_err(|e| e.to_string())??;
    let mut g = ctx.bench_stop.lock();
    if g.as_ref().is_some_and(bench::benchmark_worker_active) { return Err("A benchmark is already running.".into()); }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *g = Some(stop.clone());
    quiet_start(&ctx);
    let guard = QuietGuard(app.clone());
    let save_dir = ctx.bench_path.parent().map(|p| p.join("drive-profiles"));
    std::thread::Builder::new().name("mapio-drive-profile".into()).spawn(move || {
        let _lease = lease;
        let _quiet = guard;
        bench::profile_run::run_for_gui_raw(&target, raw, fills, recovery.unwrap_or(false), &settings, qd1_probe.unwrap_or(false), power_log, start_state, confirmed, token, &stop, save_dir, move |v| { let _ = app.emit("drive_profile", v); });
    }).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn archive_percentile_report(paths: Vec<String>) -> Result<bench::archive_report::ArchiveReport, String> {
    let entries = bench::archive_report::load_entries_from_paths(&paths)?;
    Ok(bench::archive_report::summarize_archive(&entries))
}

#[tauri::command]
async fn compare_fresh_vs_used(fresh_path: String, used_path: String) -> Result<bench::fresh_vs_used::FreshVsUsedReport, String> {
    let f_txt = std::fs::read_to_string(&fresh_path).map_err(|e| format!("{fresh_path}: {e}"))?;
    let u_txt = std::fs::read_to_string(&used_path).map_err(|e| format!("{used_path}: {e}"))?;
    let f: bench::profile::DriveProfileResult = serde_json::from_str(&f_txt).map_err(|e| format!("{fresh_path}: {e}"))?;
    let u: bench::profile::DriveProfileResult = serde_json::from_str(&u_txt).map_err(|e| format!("{used_path}: {e}"))?;
    Ok(bench::fresh_vs_used::compare_fresh_vs_used(&f, &u))
}

#[tauri::command]
async fn bench_start_multi(
    app: AppHandle,
    ctx: State<'_, Ctx>,
    mut config: bench::BenchConfig,
    drives: Vec<String>,
    parallel: bool,
    expected_target_identities: Option<std::collections::BTreeMap<String, String>>,
    per_drive_configs: Option<std::collections::BTreeMap<String, bench::BenchConfig>>,
) -> Result<(), String> {
    if !ctx.history_allowed { return Err("The data directory is a link; benchmark history cannot be saved safely.".into()); }
    if config.expected_target_identity.is_some() { return Err("A single reviewed target identity cannot authorize a multi-drive run.".into()); }
    config.telemetry_dir = bench_store::telemetry_dir(&ctx.bench_path);
    bench_group::validate(&config, &drives)?;
    bench_group::validate_group_identities(&config, &drives, expected_target_identities.as_ref())?;
    let assistant = app.state::<assistant_service::AssistantService>().inner().clone();
    let lease = tauri::async_runtime::spawn_blocking(move || assistant.reserve_benchmark()).await.map_err(|e| e.to_string())??;
    let mut g = ctx.bench_stop.lock();
    if g.as_ref().is_some_and(bench::benchmark_worker_active) { return Err("A benchmark is already running.".into()); }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *g = Some(stop.clone());
    let quiet = if config.tracking_active { None } else { quiet_start(&ctx); Some(QuietGuard(app.clone())) };
    let path = ctx.bench_path.clone();
    config.error_log_dir = path.parent().map(std::path::Path::to_path_buf);
    config.trace_dir = bench::trace_path::gui_trace_dir(&path);
    std::thread::Builder::new().name("mapio-bench-group".into()).spawn(move || {
        let _lease = lease;
        let _quiet = quiet;
        let _drain = DrainOfflineFailures(path.parent().map(std::path::Path::to_path_buf));
        let report = app.clone();
        let emit: Arc<dyn Fn(bench::BenchEvent) + Send + Sync> = Arc::new(move |mut ev| {
            if let Err(notice) = bench_group::save_terminal(&path, &ev) {
                let _ = app.emit("bench-save-error", &notice);
                let _ = app.notification().builder().title("MapIO benchmark").body(&notice).show();
                bench_store::attach_save_fault(&mut ev, &notice);
            }
            let _ = app.emit("bench", ev);
        });
        if let Err(error) = bench_group::run_group_with_overrides(config, drives, parallel, expected_target_identities, per_drive_configs, stop, emit) {
            let _ = report.emit("bench", bench::BenchEvent::Failed { error, run: bench::BenchRun { status: "failed".into(), ..Default::default() } });
        }
    }).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn tuning_report() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(tuning::report).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn end_process(pid: u32, name: String) -> Result<(), String> {
    sysmon::end_process(pid, &name)
}

/// Names the End dialog must not offer to end (the backend refuses them anyway).
#[tauri::command]
fn protected_processes() -> Vec<&'static str> {
    sysmon::PROTECTED.to_vec()
}

#[tauri::command]
fn notify(app: AppHandle, title: String, body: String) {
    let _ = app.notification().builder().title(&title).body(&body).show();
}

/// The page says whether a workload is being recorded and sends the memory and graphics alert limits.
#[tauri::command]
fn set_background_needs(recording: bool, alerts: background::AlertCfg) {
    background::set_needs(recording, alerts);
}

#[tauri::command]
async fn sys_history(ctx: State<'_, Ctx>, from: u64, to: u64) -> Result<Vec<history::SysHistPoint>, String> {
    let db = ctx.db.clone();
    tauri::async_runtime::spawn_blocking(move || history::sys_history(&db, from, to).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn sys_proc_history(ctx: State<'_, Ctx>, name: String, from: u64, to: u64) -> Result<Vec<history::SysProcHistPoint>, String> {
    let db = ctx.db.clone();
    tauri::async_runtime::spawn_blocking(move || history::sys_proc_history(&db, &name, from, to).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn fs_list(ctx: State<'_, Ctx>, path: String) -> Result<Vec<fstree::FsEntry>, String> {
    let mut entries = tauri::async_runtime::spawn_blocking(move || fstree::list_dir(&path))
        .await
        .map_err(|e| e.to_string())??;
    let e = ctx.engine.lock();
    for item in &mut entries {
        let (rb, wb, ops, hr, hw) = e.live_stats_path(&item.path);
        item.rb = rb;
        item.wb = wb;
        item.ops = ops;
        item.hr = hr;
        item.hw = hw;
    }
    Ok(entries)
}

#[tauri::command]
async fn fs_dir_sizes(path: String) -> Result<Vec<fstree::DirSize>, String> {
    tauri::async_runtime::spawn_blocking(move || fstree::scan_dir_sizes(&path))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn bench_stop(ctx: State<'_, Ctx>) {
    if let Some(s) = ctx.bench_stop.lock().as_ref() {
        s.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[tauri::command]
fn bench_history(ctx: State<'_, Ctx>, before: Option<u64>, count: Option<usize>) -> Result<Vec<serde_json::Value>, String> {
    let dir = ctx.bench_path.parent().unwrap_or(std::path::Path::new("."));
    bench_store::RunStore::new(dir).page(before, count.unwrap_or(20))
}

#[tauri::command]
fn bench_summaries(ctx: State<'_, Ctx>) -> Result<Vec<serde_json::Value>, String> {
    let dir = ctx.bench_path.parent().unwrap_or(std::path::Path::new("."));
    bench_store::RunStore::new(dir).try_list().map_err(|e| e.to_string())
}

#[tauri::command]
fn bench_run(ctx: State<'_, Ctx>, id: u64) -> Result<Option<serde_json::Value>, String> {
    let dir = ctx.bench_path.parent().unwrap_or(std::path::Path::new("."));
    bench_store::RunStore::new(dir).get(id)
}

/// A run's series file (a name from `telemetry_files`, a row's `telemetry.file` or `series_file`) for the result charts:
/// streamed from the run's series folder (`bench-telemetry` beside the history file, where every run's series go), never
/// capped, cut to the window and split into at most `max_points` buckets (min, max, mean per field). `file` is a bare name:
/// separators, `..`, a drive prefix and any extension but .jsonl/.csv are refused. `run_id` names the run the chart is
/// for; the folder is shared by all runs, so it does not narrow the lookup further.
#[tauri::command]
async fn bench_series(ctx: State<'_, Ctx>, run_id: u64, file: String, from_s: Option<f64>, to_s: Option<f64>, max_points: Option<usize>, lines: Option<String>) -> Result<bench::series_read::SeriesResponse, String> {
    let _ = run_id;
    let dir = bench_store::telemetry_dir(&ctx.bench_path).ok_or("no series folder")?;
    tauri::async_runtime::spawn_blocking(move || bench::series_read::read_in_dir(&dir, &file, from_s, to_s, max_points, lines.as_deref())).await.map_err(|e| e.to_string())?
}

/// A run's series CSV, saved where the Save dialog says (`export_save::save_series`).
#[tauri::command]
async fn save_series_csv(app: tauri::AppHandle, ctx: State<'_, Ctx>, run_id: u64, name: String, folder: Option<String>) -> Result<Option<String>, String> {
    export_save::save_series(&app, &ctx.bench_path, run_id, &name, folder.as_deref()).await
}

/// The same read for a file at an absolute path the user picked (an audit folder, an imported drive-profile run).
#[tauri::command]
async fn bench_series_path(path: String, from_s: Option<f64>, to_s: Option<f64>, max_points: Option<usize>, lines: Option<String>) -> Result<bench::series_read::SeriesResponse, String> {
    tauri::async_runtime::spawn_blocking(move || bench::series_read::read_path(&path, from_s, to_s, max_points, lines.as_deref())).await.map_err(|e| e.to_string())?
}

/// Differences between two saved runs (by id) that can make them not comparable (bench::compare_runs). An id that is
/// not in history gives an error.
#[tauri::command]
fn bench_compare(ctx: State<'_, Ctx>, a: u64, b: u64) -> Result<Vec<bench::RunDiff>, String> {
    let store = bench_store::RunStore::new(ctx.bench_path.parent().unwrap_or(std::path::Path::new(".")));
    let find = |id: u64| store.get(id)?.ok_or_else(|| format!("run {id} is not in history"));
    Ok(bench::compare_runs(&find(a)?, &find(b)?))
}

/// What the look at start found about disks MapIO may have left offline, and any disk a run left offline (for the health
/// strip). Reading the notices may look at the disks (device calls with no timeout), so it runs on the blocking pool, like
/// the other slow commands (`#[tauri::command(async)]` on a sync fn would hold an async worker thread instead). The look
/// itself allows one thread per serial at a time and one look per 30 s, so a hung device call cannot pile up threads.
/// Drives MapIO left after a Format or Sanitize that nobody has verified (the Drives view lists them next to a button).
#[tauri::command]
async fn format_markers() -> Result<Vec<bench::offline::MarkerInfo>, String> {
    tauri::async_runtime::spawn_blocking(bench::offline::unverified_markers).await.map_err(|e| e.to_string())?
}

/// The Verify and bring online button: MapIO's own check of a drive with a format/sanitize marker (the same check_format_marker the
/// command line uses); only a pass brings it online and removes the marker.
#[tauri::command]
async fn verify_and_bring_online(serial: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || bench::offline::verify_and_bring_online(&serial)).await.map_err(|e| e.to_string())?
}

/// The current LBA format of a drive, for the Drives view's "Change sector size" panel; none for a system disk or a drive whose Identify cannot be read.
/// An error is why the drive was not asked.
#[tauri::command]
async fn sector_change_state(disk_number: u32, serial: String) -> Result<Option<bench::sector_change::SectorState>, String> {
    tauri::async_runtime::spawn_blocking(move || bench::sector_change::state(disk_number, &serial)).await.map_err(|e| e.to_string())?
}

/// "Change sector size (LBA format)" for the chosen drive (ERASE confirmation, never the system disk): the PTS purge's own path (guard offline, hold, Format, read-back,
/// verified bring-online). Takes minutes; at any difference the disk stays offline and the error says so.
#[tauri::command]
async fn change_sector_size(disk_number: u32, serial: String, confirm_token: String, target_lbaf: u8) -> Result<bench::sector_change::SectorChangeReport, String> {
    tauri::async_runtime::spawn_blocking(move || bench::sector_change::change_sector_size(disk_number, &serial, &confirm_token, target_lbaf)).await.map_err(|e| e.to_string())?
}

/// The NVMe secure erases the chosen drive offers. Read only.
#[tauri::command]
async fn erase_options(disk_number: u32, serial: String) -> Result<purge::EraseOptions, String> {
    tauri::async_runtime::spawn_blocking(move || bench::secure_erase::options(disk_number, &serial)).await.map_err(|e| e.to_string())?
}

/// Runs one NVMe secure erase on the chosen drive (ERASE confirmation, never the system disk). Progress lines go out as "secure_erase_progress".
#[tauri::command]
async fn secure_erase(app: AppHandle, ctx: State<'_, Ctx>, disk_number: u32, serial: String, erase: purge::EraseChoice, confirm_token: String) -> Result<bench::secure_erase::EraseReport, String> {
    if ctx.bench_stop.lock().as_ref().is_some_and(bench::benchmark_worker_active) {
        return Err("A benchmark is running. Stop it before you erase a drive.".into());
    }
    let say = move |text: &str| {
        let _ = app.emit("secure_erase_progress", text);
    };
    tauri::async_runtime::spawn_blocking(move || bench::secure_erase::erase(disk_number, &serial, &confirm_token, erase, say)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn offline_notices() -> Result<Vec<bench::offline::Notice>, String> {
    tauri::async_runtime::spawn_blocking(bench::offline::notices).await.map_err(|e| e.to_string())
}

/// The history database's state for the UI: ok, pruned (size limit), recovered (corrupt file kept aside) or off;
/// `convertible` = an older database that `history_compact` can convert.
#[tauri::command]
fn history_state(ctx: State<'_, Ctx>) -> history::HistoryState {
    ctx.history.lock().clone()
}

/// Manual compaction of history.db (history::compact, run by the history writer): converts an older database to
/// incremental vacuum and shrinks it. Only on the user's request; never retried automatically.
#[tauri::command]
async fn history_compact(ctx: State<'_, Ctx>) -> Result<String, String> {
    let rx = history::request_compact(&ctx.history_tx)?;
    tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(std::time::Duration::from_secs(3600)).map_err(|_| "the history writer did not answer".to_string())?)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn bench_delete(ctx: State<'_, Ctx>, id: u64) -> Result<Vec<serde_json::Value>, String> {
    let store = bench_store::RunStore::new(ctx.bench_path.parent().unwrap_or(std::path::Path::new(".")));
    store.delete(id).map_err(|e| e.to_string())?;
    store.page(None, 20)
}

#[tauri::command]
fn reset_session(ctx: State<'_, Ctx>) {
    ctx.engine.lock().reset_session();
}

#[tauri::command]
fn set_view(ctx: State<'_, Ctx>, focus: String, depth: Option<u32>) {
    let mut e = ctx.engine.lock();
    e.view.focus = focus;
    e.view.depth = depth.unwrap_or(2).clamp(1, 3);
}

#[tauri::command]
fn get_settings(ctx: State<'_, Ctx>) -> Settings {
    ctx.engine.lock().settings.clone()
}

#[tauri::command]
fn set_settings(ctx: State<'_, Ctx>, settings: Settings) -> Result<bool, String> {
    if let Some(why) = &ctx.settings_block {
        return Err(why.clone());
    }
    let s = Settings::load_from_value(settings);
    s.save(&ctx.settings_path).map_err(|e| e.to_string())?;
    Ok(ctx.engine.lock().apply_settings(s))
}

#[tauri::command]
fn noise_presets() -> Vec<settings::PresetInfo> {
    settings::preset_infos()
}

#[tauri::command]
fn get_filters(ctx: State<'_, Ctx>) -> ViewFilters {
    ctx.engine.lock().view_filters.clone()
}

#[tauri::command]
fn set_filters(ctx: State<'_, Ctx>, filters: ViewFilters) {
    ctx.engine.lock().apply_view_filters(filters);
}

#[tauri::command]
async fn history_frame(ctx: State<'_, Ctx>, t: u64, focus: String) -> Result<engine::HistoryFrame, String> {
    let (settings, filters, depth) = {
        let e = ctx.engine.lock();
        (e.settings.clone(), e.view_filters.clone(), e.view.depth)
    };
    let db = ctx.db.clone();
    tauri::async_runtime::spawn_blocking(move || engine::history_frame(&db, t, &focus, &settings, &filters, depth)).await.map_err(|e| e.to_string())?
}

/// The Disks view as it was at `t` (ms), from the history database.
#[tauri::command]
async fn disk_history(ctx: State<'_, Ctx>, t: u64) -> Result<history::DiskHistoryResponse<Vec<disk::DiskFrame>>, String> {
    if !ctx.history_allowed {
        return Ok(history::DiskHistoryResponse::Unsupported { reason: "History storage is disabled for this data directory.".into() });
    }
    let state = ctx.history.lock().clone();
    if state.status == "off" {
        return Ok(history::DiskHistoryResponse::Unsupported { reason: state.error.unwrap_or_else(|| "History storage is unavailable.".into()) });
    }
    let db = ctx.db.clone();
    let ids = ctx.capture.lock().as_ref().and_then(|c| c.disks()).map(|d| d.ids());
    tauri::async_runtime::spawn_blocking(move || {
        let sec = t / 1000;
        let rows = history::disk_rows(&db, sec.saturating_sub(130), sec).map_err(|e| e.to_string())?;
        let available_metrics = ["read_iops", "write_iops", "read_bytes_per_second", "write_bytes_per_second", "average_queue_depth", "busy_percent", "read_latency_percentiles", "write_latency_percentiles", "request_size_histogram", "per_process_io"].into_iter().map(str::to_owned).collect();
        let unavailable_metrics = ["per_file_io", "drive_health"].into_iter().map(str::to_owned).collect();
        if rows.is_empty() {
            return Ok(history::DiskHistoryResponse::Available {
                samples: Vec::new(), source: "windows:history.db".into(), available_metrics, unavailable_metrics,
            });
        }
        let ids = ids.unwrap_or_else(disk::identify);
        Ok(history::DiskHistoryResponse::Available {
            samples: disk::frames_at(rows, &ids, sec), source: "windows:history.db".into(), available_metrics, unavailable_metrics,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
struct Timeline {
    points: Vec<history::TpPoint>,
    oldest: Option<u64>,
}

#[tauri::command]
async fn timeline(ctx: State<'_, Ctx>, from: u64, to: u64, step: u64) -> Result<Timeline, String> {
    let db = ctx.db.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (points, oldest) = history::timeline_with_oldest(&db, from, to, step).map_err(|e| e.to_string())?;
        Ok(Timeline { points, oldest })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn series(ctx: State<'_, Ctx>, focus: String, from: u64, to: u64, step: u64, top: Option<usize>, growth: Option<bool>) -> Result<history::SeriesSet, String> {
    let db = ctx.db.clone();
    let live = ctx.engine.lock().snapshot_live(from, to);
    tauri::async_runtime::spawn_blocking(move || {
        let mut set = history::series_with_live(&db, &focus, from, to, step, top.unwrap_or(14), &live);
        if growth.unwrap_or(false) {
            history::running_totals(&mut set);
        }
        set
    })
        .await
        .map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct SearchResult {
    paths: Vec<String>,
    procs: Vec<String>,
}

#[tauri::command]
fn search(ctx: State<'_, Ctx>, q: String) -> SearchResult {
    let e = ctx.engine.lock();
    let paths = if q.trim().is_empty() { Vec::new() } else { e.tree.search(q.trim(), engine::now_ms(), 25) };
    let ql = q.to_lowercase();
    let procs = e.tops().procs.into_iter().map(|p| p.name).filter(|n| n.to_lowercase().contains(&ql)).take(8).collect();
    SearchResult { paths, procs }
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    winapi::open_path(&path)
}

#[tauri::command]
fn reveal_path(path: String) -> Result<(), String> {
    winapi::reveal_path(&path)
}

#[tauri::command]
fn show_properties(path: String) -> Result<(), String> {
    winapi::show_properties(&path)
}

#[tauri::command]
async fn proc_icon(ctx: State<'_, Ctx>, name: String, exe: Option<String>) -> Result<Option<String>, String> {
    if let Some(v) = ctx.icons.lock().get(&name) {
        return Ok(v.clone());
    }
    let exe = exe.or_else(|| ctx.procs.lock().values().find(|p| *p.name == *name).and_then(|p| p.exe.clone()));
    let url = match exe {
        Some(e) => tauri::async_runtime::spawn_blocking(move || winapi::icon_data_url(&e)).await.ok().flatten(),
        None => None,
    };
    ctx.icons.lock().insert(name, url.clone());
    Ok(url)
}

#[tauri::command]
fn relaunch_admin(app: AppHandle) -> bool {
    if winapi::relaunch_elevated() {
        app.exit(0);
        true
    } else {
        false
    }
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn fmt_rate(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.1} GB/s", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB/s", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB/s", b / 1e3)
    } else {
        format!("{:.0} B/s", b)
    }
}

/// 32x32 tray meter: cyan read bar, amber write bar on a dark glass tile.
fn meter_icon(r: u64, w: u64) -> Image<'static> {
    const S: usize = 32;
    let mut px = vec![0u8; S * S * 4];
    let level = |b: u64| -> f64 {
        if b == 0 {
            0.0
        } else {
            ((b as f64).log10() - 3.0).clamp(0.0, 6.0) / 6.0 * 0.85 + 0.15
        }
    };
    let (lr, lw) = (level(r), level(w));
    for y in 0..S {
        for x in 0..S {
            let i = (y * S + x) * 4;
            // rounded square background
            let (dx, dy) = ((x as f64 - 15.5).abs(), (y as f64 - 15.5).abs());
            let corner = ((dx - 10.0).max(0.0).powi(2) + (dy - 10.0).max(0.0).powi(2)).sqrt();
            if corner > 5.5 {
                continue;
            }
            let mut c = [14u8, 18, 32, 235];
            let h = (31 - y) as f64 / 30.0;
            if (6..=14).contains(&x) && h <= lr {
                c = [34, 211, 238, 255];
            }
            if (17..=25).contains(&x) && h <= lw {
                c = [245, 158, 11, 255];
            }
            px[i..i + 4].copy_from_slice(&c);
        }
    }
    Image::new_owned(px, S as u32, S as u32)
}

fn start_capture(ctx: &Ctx, tx: crossbeam_channel::Sender<capture::RawEv>) {
    let elevated = winapi::is_elevated();
    let mut st = ctx.status.lock();
    st.elevated = elevated;
    if !elevated {
        st.capturing = false;
        st.error = Some("needs_admin".into());
        return;
    }
    match capture::start(tx, ctx.counters.clone(), ctx.procs.clone()) {
        Ok(c) => {
            *ctx.capture.lock() = Some(c);
            st.capturing = true;
            st.error = None;
        }
        Err(e) => {
            st.capturing = false;
            st.error = Some(e);
        }
    }
}

/// True while the window is shown and not minimized.
fn can_be_seen(h: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    // SAFETY: both only read the state of a window; a window that is gone reads as not visible.
    unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }
}

/// Tells the page whether it is on screen. Off, it draws nothing and its timers slow down; events still reach it.
fn switch_page(app: &AppHandle, on: bool) {
    if let Some(w) = app.get_webview_window("main") {
        // SAFETY: called on the window's own thread with its live controller.
        let _ = w.with_webview(move |v| unsafe {
            let _ = v.controller().SetIsVisible(on);
        });
    }
}

/// Switches the page on at once when the window comes back, without waiting for the emitter's next look.
fn wake_page(app: &AppHandle) {
    if background::active() && app.get_webview_window("main").and_then(|w| w.hwnd().ok()).is_some_and(|h| can_be_seen(windows::Win32::Foundation::HWND(h.0))) {
        switch_page(app, true);
    }
}

/// Whether the window can be seen, asked from Windows directly (the app framework's own question goes through the main
/// thread every time).
struct Shown {
    hwnd: Option<isize>,
    page_on: bool,
}

impl Shown {
    fn new(app: &AppHandle) -> Shown {
        Shown { hwnd: app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize), page_on: true }
    }

    /// Notes whether the app is in the background (window not to be seen, and nothing `busy` that needs the page), and switches the
    /// page's own drawing and timers off and on with it. Returns whether the window can be seen.
    fn update(&mut self, app: &AppHandle, busy: bool) -> bool {
        use windows::Win32::Foundation::HWND;
        let Some(h) = self.hwnd else {
            *self = Shown { page_on: self.page_on, ..Shown::new(app) };
            return false;
        };
        let visible = can_be_seen(HWND(h as *mut std::ffi::c_void));
        let page_on = visible || busy;
        background::set(!page_on);
        if page_on != self.page_on {
            self.page_on = page_on;
            switch_page(app, page_on);
        }
        visible
    }
}

/// What the tray shows, so it is changed only when the picture or the text changes.
#[derive(Default)]
struct Tray {
    icon: Vec<u8>,
    text: String,
}

impl Tray {
    fn show(&mut self, tray: &tauri::tray::TrayIcon, rates: (u64, u64)) {
        let icon = meter_icon(rates.0, rates.1);
        if icon.rgba() != self.icon.as_slice() {
            self.icon = icon.rgba().to_vec();
            let _ = tray.set_icon(Some(icon));
        }
        let text = format!("MapIO\nRead {}\nWrite {}", fmt_rate(rates.0), fmt_rate(rates.1));
        if text != self.text {
            let _ = tray.set_tooltip(Some(text.as_str()));
            self.text = text;
        }
    }
}

fn spawn_emitter(app: AppHandle) {
    std::thread::Builder::new()
        .name("mapio-emit".into())
        .spawn(move || {
            let ctx = app.state::<Ctx>();
            let mut feed_since = 0u64;
            let mut last_slow = Instant::now() - Duration::from_secs(2);
            let mut tick = 0u64;
            let mut shown = Shown::new(&app);
            let mut tray_now = Tray::default();
            let mut last_page = Instant::now();
            // Test hook, compiled only with the `ui-test-hook` feature (never in a default or shipped build): a
            // ui-cmd.txt in the data folder holding "layout:<name>", "snap" or "quit" is run once and deleted. The folder
            // is user-writable, so an unelevated process could otherwise make MapIO quit.
            #[cfg(feature = "ui-test-hook")]
            let cmd_file = ctx.db.with_file_name("ui-cmd.txt");
            loop {
                std::thread::sleep(if background::active() { Duration::from_millis(200) } else { Duration::from_millis(33) });
                tick += 1;
                let was_hidden = background::active();
                // A running test keeps the page going, and so does Cell in its own window: it talks to the page.
                let busy = ctx.bench_stop.lock().as_ref().is_some_and(bench::benchmark_worker_active) || app.get_webview_window("cell").is_some();
                let visible = shown.update(&app, busy);
                let back = was_hidden && !background::active();
                if quiet::active() { continue; } // a benchmark is measuring: no frames, no disk-stat polling
                #[cfg(feature = "ui-test-hook")]
                {
                    if tick % 30 == 0 && cmd_file.exists() {
                        let cmd = std::fs::read_to_string(&cmd_file).unwrap_or_default();
                        let _ = std::fs::remove_file(&cmd_file);
                        let cmd = cmd.trim().to_string();
                        if cmd == "quit" {
                            app.exit(0);
                        } else if cmd == "stop" {
                            // Same as Linux: ends a running benchmark through the Stop flag; the page is not told.
                            if let Some(stop) = ctx.bench_stop.lock().as_ref() {
                                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        } else if !cmd.is_empty() && cmd.len() < 100 {
                            if let Some(w) = app.get_webview_window("main") {
                                let _ = w.show();
                                let _ = w.unminimize();
                                let _ = w.set_focus();
                            }
                            let _ = app.emit("ui_cmd", cmd);
                        }
                    }
                }
                let deep = ctx.engine.lock().view.depth >= 3;
                if visible && (!deep || tick.is_multiple_of(2)) {
                    let frame = ctx.engine.lock().frame(&ctx.counters, &mut feed_since);
                    let _ = app.emit("frame", frame);
                }
                if back || last_slow.elapsed() >= Duration::from_millis(1000) {
                    last_slow = Instant::now();
                    // In the background the page gets every second's numbers together, every few seconds.
                    let page_due = !background::active() || last_page.elapsed() >= background::SLOW;
                    if page_due {
                        last_page = Instant::now();
                    }
                    let (tops, ticks, alerts, rates, alerts_on) = {
                        let mut e = ctx.engine.lock();
                        (visible.then(|| e.tops()), if page_due { e.take_ticks() } else { Vec::new() }, e.take_alerts(), e.last_rates(), e.settings.alerts)
                    };
                    if let Some(tops) = tops {
                        let _ = app.emit("tops", tops);
                    }
                    if !ticks.is_empty() {
                        let _ = app.emit("ticks", ticks);
                    }
                    let disks = ctx.capture.lock().as_ref().and_then(|c| c.disks());
                    if let Some(d) = disks {
                        if page_due || background::recording() {
                            let _ = app.emit("disks", d.frames());
                        }
                        let rows = d.take_closed();
                        if !rows.is_empty() {
                            let tx = ctx.engine.lock().history_tx();
                            let _ = tx.try_send(history::Msg::Disk(rows));
                        }
                    }
                    for a in alerts {
                        if alerts_on {
                            let _ = app
                                .notification()
                                .builder()
                                .title("MapIO: burst of writes")
                                .body(format!("{} files changed in {} within {} s", a.files, a.path, a.window_s))
                                .show();
                        }
                        let _ = app.emit("alert", a);
                    }
                    if let Some(tray) = app.tray_by_id("mapio-tray") {
                        tray_now.show(&tray, rates);
                    }
                }
            }
        })
        .ok();
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

#[tauri::command]
async fn ds_probe(drive: Option<String>) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(feature = "dstorage")]
        { serde_json::to_value(crate::dstorage::probe(drive.as_deref())).unwrap_or(serde_json::Value::Null) }
        #[cfg(not(feature = "dstorage"))]
        { let _ = drive; serde_json::json!({ "available": false, "version": "disabled", "adapters": [], "error": "built without dstorage feature" }) }
    }).await.unwrap_or(serde_json::Value::Null)
}

#[tauri::command]
async fn bypassio_state(drive: String) -> String {
    tauri::async_runtime::spawn_blocking(move || {
        #[cfg(feature = "dstorage")]
        { crate::dstorage::query_bypassio(&drive) }
        #[cfg(not(feature = "dstorage"))]
        { let _ = drive; "unavailable".into() }
    }).await.unwrap_or_else(|_| "unavailable".into())
}

/// Advanced, read only: the Phison E18 info page through the vendor tunnel. `opt_in` is the UI's opt-in and is
/// required; without it nothing is opened.
#[tauri::command]
async fn phison_info_read(disk: u32, opt_in: bool) -> Result<crate::probe::phison_info::Report, String> {
    tauri::async_runtime::spawn_blocking(move || crate::probe::phison_info::run(disk, opt_in)).await.map_err(|e| format!("Phison info task failed: {e}"))?
}

#[tauri::command]
async fn probe_drive(target: String, disk: Option<String>) -> Result<crate::bench::probe_record::ProbeSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || crate::bench::probe_record::view_drive(&target, disk.as_deref())).await.map_err(|e| format!("Probe task failed: {e}"))?
}

#[tauri::command]
fn probe_purge_preflight(req: crate::probe::purge::PurgePreflightInput) -> crate::probe::purge::PurgePreflightResult {
    crate::probe::purge::preflight_check(&req)
}

#[tauri::command]
async fn install_pawnio(ctx: State<'_, Ctx>) -> Result<String, String> {
    let root = ctx.bench_path.parent().ok_or_else(|| "App data folder is unavailable.".to_string())?.to_path_buf();
    tauri::async_runtime::spawn_blocking(move || pawnio_ram::install_pawnio(&root))
        .await
        .map_err(|e| format!("Installer task failed: {e}"))?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    local_fixture::trace("native.run.begin");
    bench::set_launch_run(&std::env::args().collect::<Vec<_>>());
    tauri::Builder::default()
        // One window only: a second launch brings the open window forward and exits. It must be the first plugin.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if bench::launch_run_arg(&args).is_some() {
                if let Ok(d) = app.path().app_local_data_dir() {
                    app_log(&d, "second launch with --run-config ignored: MapIO is already open; close it and start again");
                }
            }
            show_main(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            local_fixture::trace("windows.setup.begin");
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.set_effects(
                    tauri::window::EffectsBuilder::new()
                        .effects([tauri::window::Effect::Acrylic])
                        .build(),
                );
            }
            app.manage(assistant_service::AssistantService::new());
            let default_data = app.path().app_local_data_dir().unwrap_or_else(|_| std::env::temp_dir().join("MapIO"));
            let data = local_fixture::app_data_dir(default_data).map_err(std::io::Error::other)?;
            #[cfg(all(windows, feature = "dstorage"))]
            {
                // Same root that bench_install_tool passes to install_tool (bench_path.parent()).
                crate::dstorage::set_tools_root(data.clone());
                crate::bench::tool_installer::sweep_stale_install_files(&data);
            }
            let _ = std::fs::create_dir_all(&data);
            // A data folder that is a junction or link could send history and settings writes elsewhere: refuse it.
            let data_refused = settings::is_reparse_point(&data).then(|| format!("the data folder {} is a link or junction; history and settings are not written", data.display()));
            let settings_path = data.join("settings.json");
            let db = data.join("history.db");
            let (settings, settings_load) = match &data_refused {
                Some(why) => (Settings::load_from_value(Settings::default()), settings::SettingsLoad { status: "unreadable", bad_file: None, error: Some(why.clone()) }),
                None => Settings::load_checked(&settings_path),
            };
            let settings_block = settings_load.blocks_saving();
            let history_allowed = data_refused.is_none();
            let (hist_tx, hist_state) = history::spawn_writer(db.clone(), settings.retention_hours, settings.history_cap_mb as u64 * 1024 * 1024, data_refused.clone());
            bench_store::set_recent_runs(settings.runs_listed as usize);
            local_fixture::trace("windows.setup.history_writer_started");
            let history_tx = hist_tx.clone();
            let bench_path = data.join("bench.json");
            if history_allowed && !local_fixture::enabled() {
                let journal_root = bench::profile_guard::data_dir().join("run-journals");
                match bench_store::recover_journals(&bench_path, &journal_root) {
                    Ok(messages) => {
                        for message in messages { app_log(&data, &format!("bench recovery: {message}")); }
                    }
                    Err(error) => app_log(&data, &format!("bench recovery unavailable: {error}")),
                }
                let run_store = bench_store::RunStore::new(&data);
                if let Some(e) = run_store.migrate_legacy().error { eprintln!("history migration failed: {e}"); }
                let _ = run_store.sweep_crashed();
            }
            {
                let d = data.clone();
                bench::watch_launch_run(move |l| app_log(&d, l));
            }
            let engine = Arc::new(Mutex::new(Engine::new(settings, hist_tx)));
            let (tx, rx) = crossbeam_channel::bounded(1 << 18);
            let procs: ProcMap = Arc::new(Mutex::new(HashMap::new()));
            // The sign-in task (win_autostart.rs) starts the display session with a flag, since a task cannot set env vars.
            let display_env = if std::env::args().any(|a| a == crate::win_autostart::DISPLAY_ARG) {
                Some("1".to_string())
            } else {
                std::env::var("MAPIO_DISPLAY_MODE").ok()
            };
            let (display_mode, rotation_secs) = linux_display::display_settings(
                display_env.as_deref(),
                std::env::var("MAPIO_ROTATE_SECONDS").ok().as_deref(),
            );
            if display_mode {
                if let Some(window) = app.get_webview_window("main") {
                    window.set_fullscreen(true)?;
                }
            }
            let start_view = linux_display::start_view_from_env(std::env::var("MAPIO_START_VIEW").ok().as_deref());
            let ctx = Ctx {
                engine: engine.clone(),
                counters: Arc::new(Counters::default()),
                capture: Mutex::new(None),
                status: Mutex::new(Status { display_mode, rotation_secs, start_view, elevated: false, capturing: false, error: local_fixture::enabled().then(|| "fixture_mode".to_string()), paused: false, db: db.display().to_string(), settings: settings_load, autostart_warning: None }),                db,
                settings_path,
                icons: Mutex::new(HashMap::new()),
                procs: procs.clone(),
                bench_stop: Mutex::new(None),
                capture_tx: tx.clone(),
                bench_path,
                history: hist_state,
                history_tx,
                settings_block,
                history_allowed,
            };
            // Startup sweep: test folders a crashed benchmark left in fixed/RAM drive roots (bench::sweep_root rules),
            // logged to the app log (ui.log).
            if !local_fixture::enabled() {
                let log_dir = data.clone();
                let _ = std::thread::Builder::new().name("mapio-bench-sweep".into()).spawn(move || {
                    for s in bench::sweep_stale() { app_log(&log_dir, &format!("bench sweep: {s:?}")); }
                    for l in bench::offline::startup_recovery() { app_log(&log_dir, &format!("offline recovery: {l}")); }
                });
            }            engine::spawn_window_builder(engine.clone(), ctx.db.clone());
            engine::spawn_ingest(engine, rx, procs);
            if !local_fixture::enabled() { start_capture(&ctx, tx); }
            app.manage(ctx);
            {
                // Checked off the start-up path: Task Scheduler and the permission reads can take a moment.
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    let warning = crate::win_autostart::startup_warning();
                    h.state::<Ctx>().status.lock().autostart_warning = warning;
                });
            }
            if !local_fixture::enabled() {
                let h = app.handle().clone();
                let sys_tx = h.state::<Ctx>().engine.lock().history_tx();
                let alert_to = app.handle().clone();
                // One history row every 10 s, whatever the pace of the frames.
                let last_row = std::sync::atomic::AtomicU64::new(0);
                sysmon::spawn(move |f| {
                    let row_due = f.t.saturating_sub(last_row.load(std::sync::atomic::Ordering::Relaxed)) >= 9_500;
                    if row_due {
                        last_row.store(f.t, std::sync::atomic::Ordering::Relaxed);
                        let mut by_name: HashMap<String, history::SysProcSnap> = HashMap::new();
                        for p in &f.procs {
                            let e = by_name.entry(p.name.clone()).or_insert_with(|| history::SysProcSnap { name: p.name.clone(), ws: 0, priv_b: 0, vram: 0, gpu_util: 0.0 });
                            e.ws += p.working_set;
                            e.priv_b += p.private;
                        }
                        for g in &f.gpus {
                            for p in &g.procs {
                                let e = by_name.entry(p.name.clone()).or_insert_with(|| history::SysProcSnap { name: p.name.clone(), ws: 0, priv_b: 0, vram: 0, gpu_util: 0.0 });
                                e.vram += p.dedicated;
                                e.gpu_util = e.gpu_util.max(p.util);
                            }
                        }
                        let mut procs: Vec<history::SysProcSnap> = by_name.into_values().collect();
                        procs.sort_by(|a, b| (b.vram > 0 || b.gpu_util > 0.5).cmp(&(a.vram > 0 || a.gpu_util > 0.5)).then_with(|| b.ws.cmp(&a.ws)));
                        procs.truncate(30);
                        let gpus: Vec<history::SysGpuSnap> = f
                            .gpus
                            .iter()
                            .map(|g| history::SysGpuSnap {
                                luid: g.luid.clone(),
                                name: g.name.clone(),
                                dedicated_used: g.dedicated_used,
                                vram_total: g.vram_total,
                                shared_used: g.shared_used,
                                util: g.engines.iter().map(|e| e.util).fold(0.0f64, f64::max),
                                temp_c: g.temp_c,
                                power_w: g.power_w,
                            })
                            .collect();
                        let _ = sys_tx.try_send(history::Msg::Sys(history::SysRow {
                            sec: f.t / 1000,
                            ram_used: f.ram.in_use,
                            ram_total: f.ram.total,
                            ram_commit: f.ram.commit,
                            ram_standby: f.ram.standby,
                            pages_s: f.ram.pages_per_s,
                            faults_s: f.ram.faults_per_s,
                            gpus,
                            procs,
                        }));
                    }
                    let _ = h.emit("sys", f);
                }, move |active| {
                    let _ = alert_to.emit("sys-alerts", active);
                });
            }

            let show = MenuItem::with_id(app, "show", "Show MapIO", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            TrayIconBuilder::with_id("mapio-tray")
                .icon(meter_icon(0, 0))
                .tooltip("MapIO")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, ev| match ev.id().as_ref() {
                    "show" => show_main(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, ev| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;

            spawn_emitter(app.handle().clone());
            local_fixture::trace("windows.setup.complete");
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "cell" && matches!(event, WindowEvent::Destroyed) {
                let _ = window.app_handle().emit("cell-window-closed", ());
            }
            if window.label() == "main" {
                if matches!(event, WindowEvent::Resized(_) | WindowEvent::Focused(true)) {
                    wake_page(window.app_handle());
                }
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let to_tray = window.app_handle().state::<Ctx>().engine.lock().settings.close_to_tray;
                    if to_tray {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            export_save::save_export,
            save_series_csv,
            assistant_service::assistant_settings,
            assistant_service::assistant_discover_models,
            assistant_service::assistant_discover_local_models,
            assistant_service::assistant_discover_providers,
            assistant_service::assistant_external_quiescence_required,
            assistant_service::assistant_ack_external_quiescence,
            assistant_service::assistant_model_destination,
            assistant_service::assistant_download_model,
            assistant_service::assistant_cancel_download,
            assistant_service::assistant_download_runtime,
            assistant_service::assistant_set_api_key,
            assistant_service::assistant_has_api_key,
            assistant_service::assistant_save_settings,
            assistant_service::assistant_history_list,
            assistant_service::assistant_history_load,
            assistant_service::assistant_history_delete,
            assistant_service::assistant_send,
            assistant_service::assistant_proposal_approve,
            assistant_service::assistant_proposal_discard,
            assistant_service::assistant_proposals_clear,
            assistant_service::assistant_cancel,
            assistant_service::assistant_unload,
            assistant_window::assistant_open_window,
            assistant_window::assistant_close_window,
            status,
            display_autostart_get,
            display_autostart_set,
            ui_log,
            reset_session,
            set_scope,
            children,
            drives,
            rankings,
            rankings_all,
            set_view,
            get_settings,
            set_settings,
            noise_presets,
            get_filters,
            set_filters,
            history_frame,
            disk_history,
            timeline,
            bench_series,
            bench_series_path,
            series,
            search,
            open_path,
            reveal_path,
            show_properties,
            proc_icon,
            relaunch_admin,
            tuning_report,
            end_process,
            protected_processes,
            notify,
            set_background_needs,
            sys_history,
            sys_proc_history,
            fs_list,
            fs_dir_sizes,
            bench_engine_status,
            bench_physical_cores,
            bench_is_win11_plus,
            bench_raw_identity,
            physical_disks,
            drive_stack,
            drive_prep::drive_prep_info,
            drive_prep::drive_prep_clean,
            drive_prep::drive_prep_format,
            bench_methods,
            bench_method_config,
            bench_trim_effect,
            bench_install_tool,
            bench_start,
            crate::cell::cell_action,
            crate::cell::cell_find,
            drive_profile_plan,
            drive_profile_start,
            archive_percentile_report,
            compare_fresh_vs_used,
            bench_start_multi,
            bench_launch_config,
            bench_stop,
            bench_history,
            bench_summaries,
            bench_run,
            bench_compare,
            history_state,
            offline_notices,
            format_markers,
            verify_and_bring_online,
            sector_change_state,
            change_sector_size,
            erase_options,
            secure_erase,
            history_compact,
            health,
            bench_delete,
            install_pawnio,
            ds_probe,
            bypassio_state,
            probe_drive,
            phison_info_read,
            probe_purge_preflight,
            quit
        ])
        .build(tauri::generate_context!())
        .expect("error while building MapIO")
        .run(|app, event| {
            if let tauri::RunEvent::Ready = &event { local_fixture::trace("tauri.ready"); }
            if let tauri::RunEvent::Exit = event {
                local_fixture::trace("tauri.exit");
                if let Some(assistant) = app.try_state::<assistant_service::AssistantService>() { assistant.shutdown(); }
                if let Some(ctx) = app.try_state::<Ctx>() {
                    // A raw-write run still going holds its disk offline: ask it to stop, give it a moment to put the
                    // disk back itself, then put back whatever is left.
                    if let Some(s) = ctx.bench_stop.lock().as_ref() {
                        s.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    let left = bench::offline::restore_on_exit(std::time::Duration::from_secs(3));
                    if let Some(dir) = ctx.bench_path.parent() {
                        for l in left {
                            app_log(dir, &format!("offline disk at exit: {l}"));
                        }
                    }
                    // A stopped drive profile deletes its fill file (up to the volume's size) on its way out: give it
                    // that time, bounded, instead of leaving the file for the next start's sweep. No extra clone of
                    // the stop flag is taken here (the worker count is the Arc count).
                    let ended = ctx.bench_stop.lock().as_ref().is_none_or(|s| bench::wait_for_worker_exit(s, std::time::Duration::from_secs(20)));
                    if !ended {
                        if let Some(dir) = ctx.bench_path.parent() {
                            app_log(dir, "exit: the running test did not end within 20 s; a file it wrote may remain until the next start's sweep");
                        }
                    }
                    history::mark_clean_exit(&ctx.db);
                    if let Some(mut c) = ctx.capture.lock().take() {
                        c.stop();
                    }
                }
            }
        });
}
}

#[cfg(all(windows, feature = "gui"))]
pub use gui_app::run;

#[cfg(all(target_os = "linux", feature = "gui"))]
mod linux_gui;
#[cfg(all(target_os = "linux", feature = "gui"))]
pub use linux_gui::run;

#[cfg(test)]
mod shell_guard_tests {
    // One window only on both GUI builders: the single-instance plugin is the first plugin registered.
    #[test]
    fn both_gui_builders_register_single_instance_first() {
        for (name, src) in [("lib.rs", include_str!("lib.rs")), ("linux_gui.rs", include_str!("linux_gui.rs"))] {
            let builder = src.find("tauri::Builder::default()").unwrap_or_else(|| panic!("{name}: no Builder"));
            let first = builder + src[builder..].find(".plugin(").unwrap_or_else(|| panic!("{name}: no plugin"));
            assert!(src[first..].starts_with(".plugin(tauri_plugin_single_instance::init("), "{name}: the first plugin must be the single-instance guard");
        }
    }

    // The ui-cmd.txt test hook is compiled only with the `ui-test-hook` feature, which the default features do not enable.
    #[test]
    fn ui_command_file_hook_is_behind_a_feature_outside_the_default_build() {
        let cargo = include_str!("../Cargo.toml");
        assert!(cargo.contains("ui-test-hook = []"), "the feature is declared");
        let defaults = cargo.lines().find(|l| l.starts_with("default = ")).expect("default features");
        assert!(!defaults.contains("ui-test-hook"), "the default features must not enable it");
        let src = include_str!("lib.rs");
        let read = src.find("with_file_name(\"ui-cmd.txt\")").expect("hook present");
        let gate = src[..read].rfind("feature = \"ui-test-hook\"").expect("the hook has a feature gate");
        assert!(read - gate < 900, "the gate sits right above the file name");
    }
}

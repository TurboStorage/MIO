//! Linux desktop integration. Capture remains unavailable until a collector is connected.

use crate::{bench, bench_group, bench_store, capture_types, engine, fstree, history, linux_capture, linux_tuning, settings};
use parking_lot::Mutex;
use serde::Serialize;
use std::{path::PathBuf, sync::Arc};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, State, WindowEvent};
use tauri_plugin_notification::NotificationExt;

#[derive(Serialize, Clone)]
struct Status {
    platform: &'static str,
    display_mode: bool,
    rotation_secs: u64,
    start_view: Option<String>,
    elevated: bool,
    capturing: bool,
    error: Option<String>,
    /// True while a benchmark runs: capture is off so it cannot disturb the measurement.
    paused: bool,
    db: String,
    settings: settings::SettingsLoad,
}

struct Ctx {
    engine: Arc<Mutex<engine::State>>,
    db: PathBuf,
    settings_path: PathBuf,
    settings_block: Option<String>,
    status: Mutex<Status>,
    counters: Arc<capture_types::Counters>,
    history: history::SharedHistoryState,
    history_tx: history::HistTx,
    history_allowed: bool,
    bench_path: PathBuf,
    bench_stop: Mutex<Option<Arc<std::sync::atomic::AtomicBool>>>,
}

#[derive(Serialize)]
struct SearchResult {
    paths: Vec<String>,
    procs: Vec<String>,
}

fn linux_disk_history_metrics() -> Vec<String> {
    ["read_iops", "write_iops", "read_bytes_per_second", "write_bytes_per_second", "average_queue_depth", "busy_percent"].into_iter().map(str::to_owned).collect()
}

fn linux_disk_history_unavailable_metrics() -> Vec<String> {
    ["request_latency_percentiles", "request_size_histogram", "per_process_io", "per_file_io", "drive_health"].into_iter().map(str::to_owned).collect()
}

#[tauri::command]
fn status(ctx: State<'_, Ctx>) -> Status { ctx.status.lock().clone() }

#[derive(Serialize)]
struct HealthCounters { capturing: bool, events: u64, dropped: u64, unresolved: u64, late_drops: Option<u64>, etw_lost: Option<u64>, collector_lost: u64, collector_dropped: u64, collector_filtered: u64 }

#[tauri::command]
fn health(ctx: State<'_, Ctx>) -> HealthCounters {
    use std::sync::atomic::Ordering::Relaxed;
    HealthCounters { capturing: ctx.status.lock().capturing, events: ctx.counters.events.load(Relaxed), dropped: ctx.counters.dropped.load(Relaxed), unresolved: ctx.counters.unresolved.load(Relaxed), late_drops: None, etw_lost: None, collector_lost: ctx.counters.collector_lost.load(Relaxed), collector_dropped: ctx.counters.collector_dropped.load(Relaxed), collector_filtered: ctx.counters.collector_filtered.load(Relaxed) }
}

fn spawn_collector(app: tauri::AppHandle, tx: crossbeam_channel::Sender<capture_types::RawEv>) {
    use crate::quiet::CollectorAck;
    std::thread::Builder::new().name("mapio-linux-collector".into()).spawn(move || {
        let ctx = app.state::<Ctx>();
        let paused = || crate::quiet::active();
        let pending = || crate::quiet::collector_ack() == CollectorAck::Pending;
        let settle = |outcome: &linux_capture::PauseOutcome| crate::quiet::set_collector_ack(CollectorAck::from(outcome));
        let status = |capturing: bool, unavailable: bool| {
            let mut status = ctx.status.lock();
            status.capturing = capturing;
            status.error = if unavailable { Some("linux_collector_unavailable".into()) } else { None };
        };
        let hooks = linux_capture::LinkHooks { paused: &paused, ack_pending: &pending, settle: &settle, status: &status };
        let mut link = linux_capture::Link::new(std::path::Path::new(linux_capture::COLLECTOR_SOCKET), 0);
        loop {
            let wait = link.step(&hooks, &tx, &ctx.counters, std::time::Duration::from_secs(5));
            if !wait.is_zero() { std::thread::sleep(wait); }
        }
    }).expect("cannot start collector connection thread");
}

fn fmt_rate(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.1} GiB/s", b as f64 / (1u64 << 30) as f64) }
    else if b >= 1 << 20 { format!("{:.1} MiB/s", b as f64 / (1u64 << 20) as f64) }
    else if b >= 1 << 10 { format!("{:.0} KiB/s", b as f64 / (1u64 << 10) as f64) }
    else { format!("{b} B/s") }
}

fn meter_icon(r: u64, w: u64) -> Image<'static> {
    const S: usize = 32;
    let mut px = vec![0u8; S * S * 4];
    let level = |b: u64| -> f64 {
        if b == 0 { 0.0 } else { ((b as f64).log10() - 3.0).clamp(0.0, 6.0) / 6.0 * 0.85 + 0.15 }
    };
    let (lr, lw) = (level(r), level(w));
    for y in 0..S {
        for x in 0..S {
            let i = (y * S + x) * 4;
            let (dx, dy) = ((x as f64 - 15.5).abs(), (y as f64 - 15.5).abs());
            let corner = ((dx - 10.0).max(0.0).powi(2) + (dy - 10.0).max(0.0).powi(2)).sqrt();
            if corner > 5.5 { continue; }
            let mut c = [14u8, 18, 32, 235];
            let h = (31 - y) as f64 / 30.0;
            if (6..=14).contains(&x) && h <= lr { c = [34, 211, 238, 255]; }
            if (17..=25).contains(&x) && h <= lw { c = [245, 158, 11, 255]; }
            px[i..i + 4].copy_from_slice(&c);
        }
    }
    Image::new_owned(px, S as u32, S as u32)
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

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Test and ssh hook: `ui-cmd.txt` beside the history database holds one command, read once and deleted. See ui_cmd.rs.
fn handle_ui_cmd(app: &tauri::AppHandle, ctx: &Ctx) {
    let file = ctx.db.with_file_name("ui-cmd.txt");
    if !file.exists() { return; }
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let _ = std::fs::remove_file(&file);
    match crate::ui_cmd::parse(&text) {
        Some(crate::ui_cmd::UiCmd::Quit) => app.exit(0),
        Some(crate::ui_cmd::UiCmd::Stop) => {
            if let Some(stop) = ctx.bench_stop.lock().as_ref() { stop.store(true, std::sync::atomic::Ordering::Relaxed); }
        }
        Some(crate::ui_cmd::UiCmd::Show(cmd)) => {
            show_main(app);
            let _ = app.emit("ui_cmd", cmd);
        }
        None => {}
    }
}

fn spawn_emitter(app: tauri::AppHandle) {
    std::thread::Builder::new().name("mapio-linux-emit".into()).spawn(move || {
        let ctx = app.state::<Ctx>();
        let mut feed_since = 0;
        let mut last_slow = std::time::Instant::now();
        let mut tick: u64 = 0;
        let mut visible = false;
        let mut last_look: Option<std::time::Instant> = None;
        let mut last_page = std::time::Instant::now();
        let mut tray_now = Tray::default();
        loop {
            let slow = crate::background::active();
            std::thread::sleep(std::time::Duration::from_millis(if slow { 200 } else { 33 }));
            tick = tick.wrapping_add(1);
            // The question goes through the main thread, so it is asked five times a second, not for every frame, and not at
            // all while a benchmark measures.
            if crate::quiet::active() {
                crate::background::set(false);
            } else if last_look.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(200)) {
                last_look = Some(std::time::Instant::now());
                visible = app.get_webview_window("main").map(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false)).unwrap_or(false);
                // A running test keeps the page going, and so does Cell in its own window: it talks to the page.
                let busy = ctx.bench_stop.lock().as_ref().is_some_and(crate::bench::benchmark_worker_active) || app.get_webview_window("cell").is_some();
                crate::background::set(!visible && !busy);
            }
            if tick.is_multiple_of(if slow { 5 } else { 30 }) { handle_ui_cmd(&app, &ctx); }
            if crate::quiet::active() { continue; }
            if !ctx.status.lock().capturing { continue; }
            if visible {
                let frame = ctx.engine.lock().frame(&ctx.counters, &mut feed_since);
                let _ = app.emit("frame", frame);
            }
            let back = slow && !crate::background::active();
            if back || last_slow.elapsed() >= std::time::Duration::from_secs(1) {
                last_slow = std::time::Instant::now();
                // In the background the page gets every second's numbers together, every few seconds.
                let page_due = !crate::background::active() || last_page.elapsed() >= crate::background::SLOW;
                if page_due { last_page = std::time::Instant::now(); }
                let (tops, ticks, alerts, rates, alerts_on) = {
                    let mut engine = ctx.engine.lock();
                    (visible.then(|| engine.tops()), if page_due { engine.take_ticks() } else { Vec::new() }, engine.take_alerts(), engine.last_rates(), engine.settings.alerts)
                };
                if let Some(tops) = tops { let _ = app.emit("tops", tops); }
                if !ticks.is_empty() { let _ = app.emit("ticks", ticks); }
                for alert in alerts {
                    if alerts_on {
                        let _ = app
                            .notification()
                            .builder()
                            .title("MapIO: burst of writes")
                            .body(format!("{} files changed in {} within {} s", alert.files, alert.path, alert.window_s))
                            .show();
                    }
                    let _ = app.emit("alert", alert);
                }
                if let Some(tray) = app.tray_by_id("mapio-tray") {
                    tray_now.show(&tray, rates);
                }
            }
        }
    }).expect("cannot start event emitter thread");
}

/// Advanced, read only: the Phison E18 info page through the vendor tunnel. `opt_in` is required.
#[tauri::command]
async fn phison_info_read(disk: u32, opt_in: bool) -> Result<crate::probe::phison_info::Report, String> {
    tauri::async_runtime::spawn_blocking(move || crate::probe::phison_info::run(disk, opt_in))
        .await
        .map_err(|e| format!("Phison info task failed: {e}"))?
}

#[tauri::command]
async fn probe_drive(target: String, disk: Option<String>) -> Result<crate::bench::probe_record::ProbeSnapshot, String> {
    // A bare disk (no volume) is named by `disk`: a Windows disk number, or /dev/nvmeXnY on Linux.
    tauri::async_runtime::spawn_blocking(move || crate::bench::probe_record::view_drive(&target, disk.as_deref()))
        .await
        .map_err(|e| format!("Probe task failed: {e}"))?
}

#[tauri::command]
fn probe_purge_preflight(req: crate::probe::purge::PurgePreflightInput) -> crate::probe::purge::PurgePreflightResult {
    crate::probe::purge::preflight_check(&req)
}

#[tauri::command]
fn set_scope(ctx: State<'_, Ctx>, scope: String) { ctx.engine.lock().view.scope = engine::Scope::parse(&scope); }

#[tauri::command]
fn set_view(ctx: State<'_, Ctx>, focus: String, depth: Option<u32>) {
    let mut engine = ctx.engine.lock();
    engine.view.focus = focus;
    engine.view.depth = depth.unwrap_or(2).clamp(1, 3);
}

#[tauri::command]
fn children(ctx: State<'_, Ctx>, path: String) -> Vec<crate::model::ChildInfo> { ctx.engine.lock().children(&path) }

#[tauri::command]
async fn rankings(ctx: State<'_, Ctx>, scope: String, kind: String, focus: String, n: Option<usize>) -> Result<engine::Rankings, String> {
    let scope = engine::Scope::parse(&scope);
    let now = engine::now_ms() / 1000;
    let (since, settings, filters, live) = {
        let e = ctx.engine.lock();
        let since = e.session_since();
        let (from, to) = scope.window(now, since);
        let previous = from.saturating_sub((to - from).max(1));
        (since, e.settings.clone(), e.view_filters.clone(), e.snapshot_live(previous, to))
    };
    let db = ctx.db.clone();
    let rank_kind = kind.clone();
    let mut result = tauri::async_runtime::spawn_blocking(move || engine::rankings(&db, scope, since, &rank_kind, &focus, n.unwrap_or(25), &settings, &filters, &live))
        .await.map_err(|e| e.to_string())??;
    let engine = ctx.engine.lock();
    for row in &mut result.rows {
        let (read, write) = if kind == "procs" { engine.live_rate_proc(&row.k) } else { engine.live_rate_path(&row.k) };
        row.hr = read;
        row.hw = write;
    }
    Ok(result)
}

#[tauri::command]
async fn rankings_all(ctx: State<'_, Ctx>, scope: String, focus: String, n: Option<usize>) -> Result<engine::AllRankings, String> {
    let scope = engine::Scope::parse(&scope);
    let now = engine::now_ms() / 1000;
    let (since, settings, filters, live) = {
        let e = ctx.engine.lock();
        let since = e.session_since();
        let (from, to) = scope.window(now, since);
        let previous = from.saturating_sub((to - from).max(1));
        (since, e.settings.clone(), e.view_filters.clone(), e.snapshot_live(previous, to))
    };
    let db = ctx.db.clone();
    let mut result = tauri::async_runtime::spawn_blocking(move || engine::rankings_all(&db, scope, since, &focus, n.unwrap_or(25), &settings, &filters, &live))
        .await.map_err(|e| e.to_string())??;
    let engine = ctx.engine.lock();
    for row in result.folders.rows.iter_mut().chain(result.files.rows.iter_mut()).chain(result.drives.rows.iter_mut()) {
        (row.hr, row.hw) = engine.live_rate_path(&row.k);
    }
    for row in &mut result.procs.rows { (row.hr, row.hw) = engine.live_rate_proc(&row.k); }
    Ok(result)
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

#[derive(Serialize)]
struct Timeline { points: Vec<history::TpPoint>, oldest: Option<u64> }

#[tauri::command]
async fn timeline(ctx: State<'_, Ctx>, from: u64, to: u64, step: u64) -> Result<Timeline, String> {
    let db = ctx.db.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (points, oldest) = history::timeline_with_oldest(&db, from, to, step).map_err(|e| e.to_string())?;
        Ok(Timeline { points, oldest })
    }).await.map_err(|e| e.to_string())?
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

#[tauri::command]
fn get_settings(ctx: State<'_, Ctx>) -> settings::Settings { ctx.engine.lock().settings.clone() }

#[tauri::command]
fn set_settings(ctx: State<'_, Ctx>, settings: settings::Settings) -> Result<bool, String> {
    if let Some(why) = &ctx.settings_block { return Err(why.clone()); }
    let settings = settings::Settings::load_from_value(settings);
    settings.save(&ctx.settings_path).map_err(|e| e.to_string())?;
    Ok(ctx.engine.lock().apply_settings(settings))
}

#[tauri::command]
fn noise_presets() -> Vec<settings::PresetInfo> { settings::preset_infos() }

#[tauri::command]
fn get_filters(ctx: State<'_, Ctx>) -> settings::ViewFilters { ctx.engine.lock().view_filters.clone() }

#[tauri::command]
fn set_filters(ctx: State<'_, Ctx>, filters: settings::ViewFilters) { ctx.engine.lock().apply_view_filters(filters); }

#[tauri::command]
fn reset_session(ctx: State<'_, Ctx>) { ctx.engine.lock().reset_session(); }

#[tauri::command]
async fn fs_list(path: String) -> Result<Vec<fstree::FsEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || fstree::list_dir(&path)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn drives() -> Result<Vec<crate::linux_disk::MountRow>, String> {
    if crate::local_fixture::enabled() {
        return Ok(crate::local_fixture::synthetic_drive_row()?.into_iter().map(|(d, label, total, free)| crate::linux_disk::MountRow {
            d, label, total, free, removable: Some(false), virtual_mount: Some(true), iface: "fixture".into(), link: String::new()
        }).collect());
    }
    tauri::async_runtime::spawn_blocking(crate::linux_disk::mount_rows).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn open_path(path: String) -> Result<(), String> { crate::linux_desktop::open_path(&path) }

#[tauri::command]
async fn end_process(pid: u32, name: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || crate::linux_process::end_process(pid, &name)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn protected_processes() -> Vec<&'static str> { crate::linux_procinfo::PROTECTED.to_vec() }

#[tauri::command]
async fn fs_dir_sizes(path: String) -> Result<Vec<fstree::DirSize>, String> {
    tauri::async_runtime::spawn_blocking(move || fstree::scan_dir_sizes(&path)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn tuning_report() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(linux_tuning::report).await.map_err(|e| e.to_string())?
}

#[derive(Serialize)]
struct LinuxMemoryFrame {
    memory: crate::linux_memory::MemorySnapshot,
    vmstat: crate::linux_memory::VmstatRates,
    vmstat_error: Option<String>,
    processes: Option<crate::linux_memory::ProcessScan>,
    process_error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dimm_temps: Vec<crate::linux_memory::DimmTemp>,
}

#[tauri::command]
async fn linux_memory_snapshot() -> Result<LinuxMemoryFrame, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let memory = crate::linux_memory::read_memory()?;
        let (vmstat, vmstat_error) = match crate::linux_memory::sample_vmstat_rates() {
            Ok(rates) => (rates, None),
            Err(error) => (crate::linux_memory::VmstatRates::default(), Some(error)),
        };
        let (processes, process_error) = match crate::linux_memory::scan_processes() {
            Ok(scan) => (Some(scan), None),
            Err(error) => (None, Some(error)),
        };
        let dimm_temps = crate::linux_memory::read_dimm_temps_c();
        Ok(LinuxMemoryFrame { memory, vmstat, vmstat_error, processes, process_error, dimm_temps })
    }).await.map_err(|e| e.to_string())?
}

/// Whether the start-at-login display entry exists (see linux_autostart.rs).
#[tauri::command]
fn display_autostart_get() -> Result<bool, String> {
    Ok(crate::linux_autostart::is_enabled(&crate::linux_autostart::config_home()?))
}

/// Writes or removes the display entry for this program and returns the state now on disk.
#[tauri::command]
fn display_autostart_set(enabled: bool) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot find the MapIO program: {e}"))?;
    let exe = exe.to_str().ok_or("The MapIO program path is not valid UTF-8")?;
    let home = crate::linux_autostart::config_home()?;
    crate::linux_autostart::set_enabled(&home, exe, enabled)?;
    Ok(crate::linux_autostart::is_enabled(&home))
}

#[tauri::command]
async fn linux_gpu_snapshot() -> Result<crate::linux_gpu::GpuScan, String> {
    tauri::async_runtime::spawn_blocking(crate::linux_gpu::scan_gpu_clients).await.map_err(|e| e.to_string())?
}

/// Device-wide GPU readings: sysfs adapters and nvidia-smi (read-only, bounded by a timeout, no data when absent).
#[tauri::command]
async fn linux_gpu_adapters() -> Result<crate::linux_gpu::GpuAdapters, String> {
    tauri::async_runtime::spawn_blocking(crate::linux_gpu::read_adapters).await.map_err(|e| e.to_string())
}

/// The whole disks, with their /dev paths, for the Drive page's probe of a bare disk (no volume).
#[tauri::command]
async fn block_disks() -> Result<Vec<crate::linux_disk::BlockDisk>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let mut disks = crate::linux_disk::list_block_disks(std::path::Path::new("/sys/block"))?;
        // Each disk's driver is read once, when it is first seen.
        for disk in &mut disks {
            disk.driver = crate::drive_query::linux_disk(&disk.name).2;
        }
        Ok(disks)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The disks a raw run or drive preparation can name: the same list the Windows app shows. Read only.
#[tauri::command]
async fn physical_disks() -> Result<Vec<serde_json::Value>, String> {
    tauri::async_runtime::spawn_blocking(bench::raw_disk_list).await.map_err(|e| e.to_string())?
}

/// The layers, host memory and links of one drive (its /dev name), for its details. Reads only.
#[tauri::command]
async fn drive_stack(app: tauri::AppHandle, target: String, model: String, serial: String) -> Result<crate::drive_stack::DriveStack, String> {
    if crate::local_fixture::enabled() {
        return Err("Test data has no drive to read.".into());
    }
    let expected = crate::drive_stack::Expected { model, serial };
    // A run that kept live tracking on is a running benchmark too.
    let running = move || crate::quiet::active() || app.state::<Ctx>().bench_stop.lock().as_ref().is_some_and(crate::bench::benchmark_worker_active);
    tauri::async_runtime::spawn_blocking(move || crate::drive_stack::read(&target, &expected, &running)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn bench_is_win11_plus() -> bool { false }

#[tauri::command]
async fn linux_disk_snapshot() -> Result<Vec<crate::linux_disk::DiskCounters>, String> {
    tauri::async_runtime::spawn_blocking(crate::linux_disk::read_diskstats).await.map_err(|e| e.to_string())?
}

/// Ends the benchmark pause when dropped (normal end, error, or a panic in the benchmark thread).
struct QuietGuard(tauri::AppHandle);
impl Drop for QuietGuard {
    fn drop(&mut self) {
        let ctx = self.0.state::<Ctx>();
        crate::quiet::set(false);
        ctx.status.lock().paused = false;
    }
}

#[tauri::command]
fn bench_engine_status(tool_paths: std::collections::BTreeMap<String, String>) -> Vec<bench::EngineStatus> {
    bench::engine_status(&tool_paths)
}

#[tauri::command]
fn bench_physical_cores() -> usize {
    bench::physical_core_count()
}

/// Drives MapIO left held after an erase that nobody has verified (the Drives view lists them next to a button).
#[tauri::command]
async fn format_markers() -> Result<Vec<bench::offline::MarkerInfo>, String> {
    tauri::async_runtime::spawn_blocking(bench::offline::unverified_markers).await.map_err(|e| e.to_string())?
}

/// The Verify button: MapIO's own check of a drive with a format/sanitize marker; only a pass frees it and removes the marker.
#[tauri::command]
async fn verify_and_bring_online(serial: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || bench::offline::verify_and_bring_online(&serial)).await.map_err(|e| e.to_string())?
}

/// The NVMe secure erases the chosen drive offers. Read only.
#[tauri::command]
async fn erase_options(disk_number: u32, serial: String) -> Result<crate::purge::EraseOptions, String> {
    tauri::async_runtime::spawn_blocking(move || bench::secure_erase::options(disk_number, &serial)).await.map_err(|e| e.to_string())?
}

/// Runs one NVMe secure erase on the chosen drive (ERASE confirmation, never the system disk). Progress lines go out as "secure_erase_progress".
#[tauri::command]
async fn secure_erase(app: tauri::AppHandle, ctx: State<'_, Ctx>, disk_number: u32, serial: String, erase: crate::purge::EraseChoice, confirm_token: String) -> Result<bench::secure_erase::EraseReport, String> {
    if crate::local_fixture::enabled() {
        return Err("The secure erase is disabled in fixture mode.".into());
    }
    if ctx.bench_stop.lock().as_ref().is_some_and(bench::benchmark_worker_active) {
        return Err("A benchmark is running. Stop it before you erase a drive.".into());
    }
    let say = move |text: &str| {
        let _ = app.emit("secure_erase_progress", text);
    };
    tauri::async_runtime::spawn_blocking(move || bench::secure_erase::erase(disk_number, &serial, &confirm_token, erase, say)).await.map_err(|e| e.to_string())?
}

/// Read-only identity of a physical drive number for the raw-target lock (model, serial, size). Opens nothing for writing.
#[tauri::command]
fn bench_raw_identity(disk_number: u32) -> Result<bench::RawIdentity, String> {
    bench::raw_identity(disk_number)
}

/// The reviewer methods (what each copies and what it differs in). Lists only; starts nothing.
#[tauri::command]
fn bench_methods() -> Vec<bench::method::MethodInfo> {
    bench::method::methods()
}

/// The run config a reviewer method builds for a drive, span and profile. Builds only; starts nothing.
#[tauri::command]
fn bench_method_config(id: String, drive: String, size_mb: u64, profile: String) -> Result<bench::BenchConfig, String> {
    bench::method::method_config(&id, &drive, size_mb, &profile)
}

/// The opt-in TRIM-effect check (bench::trim_effect), same code path as the Windows app. Blocking I/O runs off the runtime.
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
fn search(ctx: State<'_, Ctx>, q: String) -> SearchResult {
    let engine = ctx.engine.lock();
    let query = q.trim();
    let paths = if query.is_empty() {
        Vec::new()
    } else {
        engine.tree.search(query, engine::now_ms(), 25)
    };
    let query_lower = query.to_lowercase();
    let procs = engine
        .tops()
        .procs
        .into_iter()
        .map(|process| process.name)
        .filter(|name| name.to_lowercase().contains(&query_lower))
        .take(8)
        .collect();

    SearchResult { paths, procs }
}

#[tauri::command]
async fn sys_proc_history(
    ctx: State<'_, Ctx>,
    name: String,
    from: u64,
    to: u64,
) -> Result<Vec<history::SysProcHistPoint>, String> {
    let db = ctx.db.clone();
    tauri::async_runtime::spawn_blocking(move || {
        history::sys_proc_history(&db, &name, from, to).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn disk_history(ctx: State<'_, Ctx>, t: u64) -> Result<history::DiskHistoryResponse<Vec<crate::linux_disk::DiskHistoryFrame>>, String> {
    if !ctx.history_allowed {
        return Ok(history::DiskHistoryResponse::Unsupported { reason: "History storage is disabled for this data directory.".into() });
    }
    let state = ctx.history.lock().clone();
    if state.status == "off" {
        return Ok(history::DiskHistoryResponse::Unsupported { reason: state.error.unwrap_or_else(|| "History storage is unavailable.".into()) });
    }
    let db = ctx.db.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let sec = t / 1000;
        let rows = history::disk_rows(&db, sec.saturating_sub(119), sec).map_err(|e| format!("Could not query disk history: {e}"))?;
        let available_metrics = linux_disk_history_metrics();
        let unavailable_metrics = linux_disk_history_unavailable_metrics();
        if rows.is_empty() {
            return Ok(history::DiskHistoryResponse::Available { samples: Vec::new(), source: "linux:/proc/diskstats".into(), available_metrics, unavailable_metrics });
        }
        let ids = crate::linux_disk::disk_identities(std::path::Path::new("/sys/block"))
            .map_err(|e| format!("Could not resolve Linux disk identities for replay: {e}"))?;
        Ok(history::DiskHistoryResponse::Available {
            samples: crate::linux_disk::history_frames(rows, &ids, sec), source: "linux:/proc/diskstats".into(), available_metrics, unavailable_metrics,
        })
    }).await.map_err(|e| format!("Disk history query task failed: {e}"))?
}

/// One SMART read of a controller for the live frame (read-only Get Log Page 02h with RAE set). Returns the reason
/// when there is no health: no admin rights, the drive busy or under test, or no readable log.
fn read_health(controller: &str) -> Result<crate::linux_disk::HealthView, String> {
    use crate::linux_smart::SmartError;
    match crate::linux_smart::read_smart(controller, false) {
        Ok(smart) => Ok(crate::linux_disk::health_view(&smart, crate::linux_smart::hwmon_temp_c(controller))),
        Err(SmartError::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(crate::linux_disk::NEEDS_ADMIN_REASON.into()),
        Err(SmartError::Busy) => Err("busy: health is read once the drive is idle".into()),
        Err(SmartError::UnderTest) => Err("under test: health is not read".into()),
        Err(e) => Err(format!("no SMART log ({e:?})")),
    }
}

fn spawn_disk_history_sampler(app: tauri::AppHandle) {
    std::thread::Builder::new().name("mapio-linux-disk-history".into()).spawn(move || {
        let ctx = app.state::<Ctx>();
        let mut previous: Option<(std::time::Instant, Vec<crate::linux_disk::DiskCounters>)> = None;
        let mut live: std::collections::HashMap<u32, crate::linux_disk::LiveTrack> = Default::default();
        let mut health: std::collections::HashMap<String, crate::linux_disk::HealthTrack> = Default::default();
        let mut live_at: Option<std::time::Instant> = None;
        let mut last_sent = None;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if crate::quiet::active() {
                previous = None;
                live.clear();
                live_at = None;
                continue;
            }
            // Live Disks view: one sysfs read per whole disk each second (stat, inflight, blk-mq). Read-only; no device
            // is opened and nothing is written.
            let now_live = std::time::Instant::now();
            if let Ok(identities) = crate::linux_disk::disk_identities(std::path::Path::new("/sys/block")) {
                let elapsed = live_at.map(|at| now_live.duration_since(at).as_secs_f64()).unwrap_or(0.0);
                let sec = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                let mut frames = Vec::new();
                for id in &identities {
                    match crate::linux_disk::read_live_sample(&std::path::Path::new("/sys/block").join(&id.name)) {
                        Ok(sample) => {
                            if let Some(mut frame) = live.entry(id.n).or_default().step(id, sample, elapsed, sec) {
                                // Per-request histograms from the block trace (CAP-04-014): the last 10 s for this disk.
                                let win = crate::blk_trace::window(id.major, id.minor, sec);
                                frame.r_p95 = crate::blk_trace::p95(&win.lat_r);
                                frame.w_p95 = crate::blk_trace::p95(&win.lat_w);
                                frame.hist_active = win.active;
                                frame.hist_lost = win.lost;
                                frame.hist_unmatched = win.unmatched;
                                frame.lat_r = win.lat_r;
                                frame.lat_w = win.lat_w;
                                frame.sizes = win.sizes;
                                if let Some(ctl) = crate::linux_disk::controller_of_namespace(&id.name) {
                                    let track = health.entry(ctl.clone()).or_default();
                                    // Health is read for every NVMe controller, as Windows reads it for every disk. The read is
                                    // read-only: SMART/Health log 02h (Get Log Page) with RAE set, so no error or event is cleared.
                                    if track.due(now_live) { track.record(now_live, read_health(&ctl)); }
                                    frame.health = track.view.as_ref().and_then(|v| serde_json::to_value(v).ok());
                                    frame.health_note = track.note.clone();
                                }
                                frames.push(frame);
                            }
                        }
                        Err(_) => { live.remove(&id.n); }
                    }
                }
                // In the background the page gets a frame every few seconds; each one holds the last two minutes.
                let due = !crate::background::active() || crate::background::recording() || last_sent.is_none_or(|t: std::time::Instant| t.elapsed() >= crate::background::SLOW);
                if due && !frames.is_empty() {
                    last_sent = Some(std::time::Instant::now());
                    let _ = app.emit("disks", frames);
                }
            }
            live_at = Some(now_live);
            if !ctx.history_allowed || ctx.history.lock().status == "off" { continue; }
            let current = match crate::linux_disk::read_diskstats() {
                Ok(rows) => rows,
                Err(error) => { eprintln!("mapio disk history sample failed: {error}"); previous = None; continue; }
            };
            let identities = match crate::linux_disk::disk_identities(std::path::Path::new("/sys/block")) {
                Ok(rows) => rows,
                Err(error) => { eprintln!("mapio disk history identity scan failed: {error}"); previous = None; continue; }
            };
            let now = std::time::Instant::now();
            if let Some((at, before)) = previous.take() {
                let elapsed = now.duration_since(at).as_secs_f64();
                let sec = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                let rows = crate::linux_disk::history_rows(&before, &current, &identities, elapsed, sec);
                if !rows.is_empty() { let _ = ctx.history_tx.try_send(history::Msg::Disk(rows)); }
            }
            previous = Some((now, current));
        }
    }).expect("cannot start Linux disk history sampler");
}

fn spawn_sys_history_sampler(app: tauri::AppHandle) {
    std::thread::Builder::new().name("mapio-linux-sys-history".into()).spawn(move || {
        let ctx = app.state::<Ctx>();
        let mut prev_vm: Option<(std::time::Instant, crate::linux_memory::VmstatCounters)> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            if crate::quiet::active() {
                prev_vm = None;
                continue;
            }
            if !ctx.history_allowed || ctx.history.lock().status == "off" { continue; }
            let Ok(mem) = crate::linux_memory::read_memory() else { continue; };
            let now = std::time::Instant::now();
            let cur_vm = std::fs::read_to_string("/proc/vmstat").ok().map(|t| crate::linux_memory::parse_vmstat(&t));
            let (pages_s, faults_s) = match (&prev_vm, &cur_vm) {
                (Some((at, before)), Some(after)) => {
                    let rates = crate::linux_memory::vmstat_rates_between(before, after, now.duration_since(*at));
                    (
                        rates.page_in_kib_per_second.unwrap_or(0.0) + rates.page_out_kib_per_second.unwrap_or(0.0),
                        rates.faults_per_second.unwrap_or(0.0),
                    )
                }
                _ => (0.0, 0.0),
            };
            prev_vm = cur_vm.map(|v| (now, v));
            let gpus = crate::linux_gpu::read_gpu_adapters()
                .into_iter()
                .map(|g| history::SysGpuSnap {
                    luid: g.card.clone(),
                    name: g.card,
                    dedicated_used: g.vram_used.unwrap_or(0),
                    vram_total: g.vram_total.unwrap_or(0),
                    shared_used: 0,
                    util: g.util.unwrap_or(0.0),
                    temp_c: g.temp_c,
                    power_w: g.power_w,
                })
                .collect();
            let sec = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let ram_used = mem.total.saturating_sub(mem.available.or(mem.free).unwrap_or(0));
            let _ = ctx.history_tx.try_send(history::Msg::Sys(history::SysRow {
                sec,
                ram_used,
                ram_total: mem.total,
                ram_commit: mem.committed.unwrap_or(ram_used),
                ram_standby: mem.cached.unwrap_or(0),
                pages_s,
                faults_s,
                gpus,
                procs: Vec::new(),
            }));
        }
    }).expect("cannot start Linux sys history sampler");
}

#[tauri::command]
fn reveal_path(path: String) -> Result<(), String> {
    crate::linux_desktop::reveal_path(&path)
}

#[tauri::command]
fn show_properties(path: String) -> Result<(), String> {
    crate::linux_desktop::show_properties(&path)
}

#[tauri::command]
fn proc_icon(name: String, exe: Option<String>) -> Option<String> {
    crate::linux_desktop::proc_icon(&name, exe.as_deref())
}

/// The page says whether a workload is being recorded and sends the memory and graphics alert limits.
#[tauri::command]
fn set_background_needs(recording: bool, alerts: crate::background::AlertCfg) {
    crate::background::set_needs(recording, alerts);
}

#[tauri::command]
fn notify(app: tauri::AppHandle, title: String, body: String) {
    let _ = app.notification().builder().title(&title).body(&body).show();
}

#[tauri::command]
fn bench_launch_config() -> Result<Option<serde_json::Value>, String> {
    bench::take_launch_config()
}

#[tauri::command]
async fn bench_start(app: tauri::AppHandle, ctx: State<'_, Ctx>, mut config: bench::BenchConfig, reviewed_profile: Option<serde_json::Value>) -> Result<(), String> {
    if crate::local_fixture::enabled() { return start_fixture_bench(app, ctx, config).await; }
    bench::validate_expected_target_identity(&config)?;
    crate::assistant_proposals::reviewed_start_profile(config.expected_target_identity.is_some(), reviewed_profile.as_ref())?;
    config.telemetry_dir = bench_store::telemetry_dir(&ctx.bench_path);
    if !ctx.history_allowed { return Err("The data directory is a link; benchmark history cannot be saved safely.".into()); }
    let assistant = app.state::<crate::assistant_service::AssistantService>().inner().clone();
    let lease = tauri::async_runtime::spawn_blocking(move || assistant.reserve_benchmark()).await.map_err(|e| e.to_string())??;
    let mut running = ctx.bench_stop.lock();
    if let Some(stop) = running.as_ref() {
        if bench::benchmark_worker_active(stop) { return Err("A benchmark is already running.".into()); }
    }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *running = Some(stop.clone());
    // Live tracking is paused for the run unless the user chose to keep it (recorded in the run).
    let quiet = if config.tracking_active { None } else {
        crate::quiet::begin_with_collector_ack();
        ctx.status.lock().paused = true;
        Some(QuietGuard(app.clone()))
    };
    let path = ctx.bench_path.clone();
    // Every failed request of the run is logged in a file next to the saved results (never capped).
    config.error_log_dir = path.parent().map(std::path::Path::to_path_buf);
    // Trace names in the config are names inside this folder (`traces` beside the data file); a config cannot set it.
    config.trace_dir = bench::trace_path::gui_trace_dir(&path);
    std::thread::Builder::new().name("mapio-bench".into()).spawn(move || {
        let _lease = lease;
        let _quiet = quiet; // capture resumes when this thread ends, however it ends
        let recorder = bench_store::Recorder::new(path.parent().unwrap_or(std::path::Path::new(".")));
        bench::run(config, stop, move |mut event| {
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

async fn start_fixture_bench(app: tauri::AppHandle, ctx: State<'_, Ctx>, config: bench::BenchConfig) -> Result<(), String> {
    let target = crate::local_fixture::target_path()?.ok_or("Fixture target is unavailable")?;
    let target = target.to_string_lossy().into_owned();
    if matches!(config.target.as_ref(), Some(bench::BenchTarget::Physical { .. })) || config.drive != target ||
        config.target.as_ref().is_some_and(|t| !matches!(t, bench::BenchTarget::File { drive } if drive == &target)) ||
        config.expected_target_identity.as_deref() != crate::local_fixture::target_identity(&target).as_deref() {
        return Err("Fixture mode accepts only its synthetic file target and reviewed identity".into());
    }
    let assistant = app.state::<crate::assistant_service::AssistantService>().inner().clone();
    let lease = tauri::async_runtime::spawn_blocking(move || assistant.reserve_benchmark()).await.map_err(|e| e.to_string())??;
    let mut running = ctx.bench_stop.lock();
    if running.as_ref().is_some_and(bench::benchmark_worker_active) { return Err("A benchmark is already running.".into()); }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *running = Some(stop.clone());
    let path = ctx.bench_path.clone();
    std::thread::Builder::new().name("mapio-fixture-bench".into()).spawn(move || {
        let _lease = lease;
        crate::bench_fixture::run_job(stop, crate::bench_fixture::Outcome::Complete, move |mut event| {
            let mut save_fault: Option<String> = None;
            if let bench::BenchEvent::Done { run } | bench::BenchEvent::Failed { run, .. } | bench::BenchEvent::Stopped { run } = &event {
                if run.fixture_only {
                    if let Ok(value) = serde_json::to_value(run) {
                        if let Err(e) = bench_store::insert_run(&path, value) {
                            let notice = bench_store::unsaved_run_notice(run.id, &e);
                            let _ = app.emit("bench-save-error", &notice);
                            let _ = app.notification().builder().title("MapIO benchmark").body(&notice).show();
                            save_fault = Some(notice);
                        }
                    }
                }
            }
            if let Some(fault) = save_fault.as_deref() {
                bench_store::attach_save_fault(&mut event, fault);
            }
            let _ = app.emit("bench", event);
        });
    }).map_err(|e| e.to_string())?;
    Ok(())
}

/// Drive profile: what a run would write (drive, bytes, wear, safety stops, the confirmation token), or why it is
/// refused. Writes nothing.
#[tauri::command]
fn drive_profile_plan(target: String, fills: u8, recovery: Option<bool>, raw: Option<bench::profile::RawTargetCfg>, settings: Option<bench::profile_run::DriveProfileSettings>) -> Result<bench::profile::Plan, String> {
    let settings = settings.unwrap_or_default();
    match raw {
        Some(r) => bench::profile_run::plan_for_raw(bench::name_raw_device(r)?, fills, recovery.unwrap_or(false), &settings),
        None => bench::profile_run::plan_for(&target, fills, recovery.unwrap_or(false), &settings),
    }
}

/// Drive profile run. `confirmed` is the user's tick on the confirmation; `token` is the plan token that tick was for.
/// Events: "drive_profile".
#[tauri::command]
#[allow(clippy::too_many_arguments)] // each argument is a separate input; a parameter struct would be a design change
async fn drive_profile_start(app: tauri::AppHandle, ctx: State<'_, Ctx>, target: String, fills: u8, recovery: Option<bool>, settings: Option<bench::profile_run::DriveProfileSettings>, qd1_probe: Option<bool>, power_log: Option<String>, raw: Option<bench::profile::RawTargetCfg>, start_state: Option<String>, confirmed: bool, token: Option<String>) -> Result<(), String> {
    let settings = settings.unwrap_or_default();
    let raw = raw.map(bench::name_raw_device).transpose()?;
    let busy = ctx.bench_stop.lock().as_ref().is_some_and(bench::benchmark_worker_active);
    if let Some(why) = bench::profile_run::start_refusal(ctx.history_allowed, confirmed, token.as_deref(), busy) { return Err(why); }
    let assistant = app.state::<crate::assistant_service::AssistantService>().inner().clone();
    let lease = tauri::async_runtime::spawn_blocking(move || assistant.reserve_benchmark()).await.map_err(|e| e.to_string())??;
    let mut running = ctx.bench_stop.lock();
    if running.as_ref().is_some_and(bench::benchmark_worker_active) { return Err("A benchmark is already running.".into()); }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *running = Some(stop.clone());
    crate::quiet::begin_with_collector_ack();
    ctx.status.lock().paused = true;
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
    app: tauri::AppHandle,
    ctx: State<'_, Ctx>,
    mut config: bench::BenchConfig,
    drives: Vec<String>,
    parallel: bool,
    expected_target_identities: Option<std::collections::BTreeMap<String, String>>,
    per_drive_configs: Option<std::collections::BTreeMap<String, bench::BenchConfig>>,
) -> Result<(), String> {
    config.telemetry_dir = bench_store::telemetry_dir(&ctx.bench_path);
    if !ctx.history_allowed { return Err("The data directory is a link; benchmark history cannot be saved safely.".into()); }
    if config.expected_target_identity.is_some() { return Err("A single reviewed target identity cannot authorize a multi-drive run.".into()); }
    bench_group::validate(&config, &drives)?;
    bench_group::validate_group_identities(&config, &drives, expected_target_identities.as_ref())?;
    let assistant = app.state::<crate::assistant_service::AssistantService>().inner().clone();
    let lease = tauri::async_runtime::spawn_blocking(move || assistant.reserve_benchmark()).await.map_err(|e| e.to_string())??;
    let mut running = ctx.bench_stop.lock();
    if let Some(stop) = running.as_ref() {
        if bench::benchmark_worker_active(stop) { return Err("A benchmark is already running.".into()); }
    }
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *running = Some(stop.clone());
    let quiet = if config.tracking_active { None } else {
        crate::quiet::begin_with_collector_ack();
        ctx.status.lock().paused = true;
        Some(QuietGuard(app.clone()))
    };
    let path = ctx.bench_path.clone();
    // Every failed request of the run is logged in a file next to the saved results (never capped).
    config.error_log_dir = path.parent().map(std::path::Path::to_path_buf);
    // Trace names in the config are names inside this folder (`traces` beside the data file); a config cannot set it.
    config.trace_dir = bench::trace_path::gui_trace_dir(&path);
    std::thread::Builder::new().name("mapio-bench-group".into()).spawn(move || {
        let _lease = lease;
        let _quiet = quiet;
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
fn bench_stop(ctx: State<'_, Ctx>) {
    if let Some(stop) = ctx.bench_stop.lock().as_ref() { stop.store(true, std::sync::atomic::Ordering::Relaxed); }
}

#[tauri::command]
fn bench_history(ctx: State<'_, Ctx>, before: Option<u64>, count: Option<usize>) -> Result<Vec<serde_json::Value>, String> {
    if !ctx.history_allowed { return Err("The data directory is a link.".into()); }
    let dir = ctx.bench_path.parent().unwrap_or(std::path::Path::new("."));
    bench_store::RunStore::new(dir).page(before, count.unwrap_or(20))
}

#[tauri::command]
fn bench_summaries(ctx: State<'_, Ctx>) -> Result<Vec<serde_json::Value>, String> {
    if !ctx.history_allowed { return Err("The data directory is a link.".into()); }
    let dir = ctx.bench_path.parent().unwrap_or(std::path::Path::new("."));
    bench_store::RunStore::new(dir).try_list().map_err(|e| e.to_string())
}

#[tauri::command]
fn bench_run(ctx: State<'_, Ctx>, id: u64) -> Result<Option<serde_json::Value>, String> {
    if !ctx.history_allowed { return Err("The data directory is a link.".into()); }
    let dir = ctx.bench_path.parent().unwrap_or(std::path::Path::new("."));
    bench_store::RunStore::new(dir).get(id)
}

/// A run's series file for the result charts (see `bench::series_read`); same rules as the Windows build's command.
#[tauri::command]
async fn bench_series(ctx: State<'_, Ctx>, run_id: u64, file: String, from_s: Option<f64>, to_s: Option<f64>, max_points: Option<usize>, lines: Option<String>) -> Result<bench::series_read::SeriesResponse, String> {
    let _ = run_id;
    let dir = bench_store::telemetry_dir(&ctx.bench_path).ok_or("no series folder")?;
    tauri::async_runtime::spawn_blocking(move || bench::series_read::read_in_dir(&dir, &file, from_s, to_s, max_points, lines.as_deref())).await.map_err(|e| e.to_string())?
}

/// The same read for a file at an absolute path the user picked.
#[tauri::command]
async fn bench_series_path(path: String, from_s: Option<f64>, to_s: Option<f64>, max_points: Option<usize>, lines: Option<String>) -> Result<bench::series_read::SeriesResponse, String> {
    tauri::async_runtime::spawn_blocking(move || bench::series_read::read_path(&path, from_s, to_s, max_points, lines.as_deref())).await.map_err(|e| e.to_string())?
}

/// A run's series CSV, saved where the Save dialog says (`export_save::save_series`).
#[tauri::command]
async fn save_series_csv(app: tauri::AppHandle, ctx: State<'_, Ctx>, run_id: u64, name: String, folder: Option<String>) -> Result<Option<String>, String> {
    if !ctx.history_allowed { return Err("The data directory is a link.".into()); }
    crate::export_save::save_series(&app, &ctx.bench_path, run_id, &name, folder.as_deref()).await
}

#[tauri::command]
fn bench_compare(ctx: State<'_, Ctx>, a: u64, b: u64) -> Result<Vec<bench::RunDiff>, String> {
    if !ctx.history_allowed { return Err("The data directory is a link.".into()); }
    let store = bench_store::RunStore::new(ctx.bench_path.parent().unwrap_or(std::path::Path::new(".")));
    let find = |id: u64| store.get(id)?.ok_or_else(|| format!("run {id} is not in history"));
    Ok(bench::compare_runs(&find(a)?, &find(b)?))
}

#[tauri::command]
fn bench_delete(ctx: State<'_, Ctx>, id: u64) -> Result<Vec<serde_json::Value>, String> {
    if !ctx.history_allowed { return Err("The data directory is a link.".into()); }
    let store = bench_store::RunStore::new(ctx.bench_path.parent().unwrap_or(std::path::Path::new(".")));
    store.delete(id).map_err(|e| e.to_string())?;
    store.page(None, 20)
}

#[tauri::command]
async fn sys_history(ctx: State<'_, Ctx>, from: u64, to: u64) -> Result<Vec<history::SysHistPoint>, String> {
    let db = ctx.db.clone();
    tauri::async_runtime::spawn_blocking(move || history::sys_history(&db, from, to).map_err(|e| e.to_string())).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn history_state(ctx: State<'_, Ctx>) -> history::HistoryState { ctx.history.lock().clone() }

#[tauri::command]
async fn history_compact(ctx: State<'_, Ctx>) -> Result<String, String> {
    let rx = history::request_compact(&ctx.history_tx)?;
    tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(std::time::Duration::from_secs(3600)).map_err(|_| "the history writer did not answer".to_string())?)
        .await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn quit(app: tauri::AppHandle) { app.exit(0); }

/// Appends one line from the UI to ui.log next to history.db, as on Windows (the UI sends every console warning and error
/// here; without this command Linux kept no UI log at all, "launch run:" lines included).
#[tauri::command]
fn ui_log(ctx: State<'_, Ctx>, line: String) {
    if let Some(dir) = ctx.db.parent() {
        settings::append_app_log(dir, &line);
    }
}

pub fn run() {
    crate::local_fixture::trace("native.run.begin");
    bench::set_launch_run(&std::env::args().collect::<Vec<_>>());
    tauri::Builder::default()
        // One window only, as on Windows: a second launch brings the open window forward and exits. It must be the first plugin.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            crate::local_fixture::trace("linux.setup.begin");
            app.manage(crate::assistant_service::AssistantService::new());
            let default_data = app.path().app_local_data_dir()?;
            let data = crate::local_fixture::app_data_dir(default_data).map_err(std::io::Error::other)?;
            std::fs::create_dir_all(&data)?;
            let data_refused = settings::is_reparse_point(&data).then(|| format!("the data folder {} is a link; history and settings are not written", data.display()));
            let settings_path = data.join("settings.json");
            let db = data.join("history.db");
            let (settings, settings_load) = match &data_refused {
                Some(why) => (settings::Settings::load_from_value(settings::Settings::default()), settings::SettingsLoad { status: "unreadable", bad_file: None, error: Some(why.clone()) }),
                None => settings::Settings::load_checked(&settings_path),
            };
            let settings_block = settings_load.blocks_saving();
            let history_allowed = data_refused.is_none();
            let (history_tx, history) = history::spawn_writer(db.clone(), settings.retention_hours, settings.history_cap_mb as u64 * 1024 * 1024, data_refused);
            bench_store::set_recent_runs(settings.runs_listed as usize);
            let engine = Arc::new(Mutex::new(engine::State::new(settings, history_tx.clone())));
            engine::spawn_window_builder(engine.clone(), db.clone());
            let (tx, rx) = crossbeam_channel::bounded(1 << 18);
            crate::local_fixture::trace("linux.setup.history_writer_started");
            let procs: capture_types::ProcMap = Arc::new(Mutex::new(std::collections::HashMap::new()));
            engine::spawn_ingest(engine.clone(), rx, procs);
            let counters = Arc::new(capture_types::Counters::default());
            let (display_mode, rotation_secs) = crate::linux_display::display_settings(std::env::var("MAPIO_DISPLAY_MODE").ok().as_deref(), std::env::var("MAPIO_ROTATE_SECONDS").ok().as_deref());
            if display_mode {
                if let Some(window) = app.get_webview_window("main") { window.set_fullscreen(true)?; }
            }
            let error = Some(if crate::local_fixture::enabled() { "fixture_mode".to_string() } else { "linux_collector_unavailable".to_string() });
            let start_view = std::env::var("MAPIO_START_VIEW").ok().filter(|v| v.len() < 16 && v.chars().all(|c| c.is_ascii_alphanumeric()));
            let status = Status { platform: "linux", display_mode, rotation_secs, start_view, elevated: false, capturing: false, error, paused: false, db: db.display().to_string(), settings: settings_load };
            let bench_path = data.join("bench.json");
            if history_allowed && !crate::local_fixture::enabled() {
                let journal_root = bench::profile_guard::data_dir().join("run-journals");
                match bench_store::recover_journals(&bench_path, &journal_root) {
                    Ok(messages) => {
                        for message in messages { settings::append_app_log(&data, &format!("bench recovery: {message}")); }
                    }
                    Err(error) => settings::append_app_log(&data, &format!("bench recovery unavailable: {error}")),
                }
                let run_store = bench_store::RunStore::new(&data);
                if let Some(e) = run_store.migrate_legacy().error { eprintln!("history migration failed: {e}"); }
                let _ = run_store.sweep_crashed();
            }
            {
                let d = data.clone();
                bench::watch_launch_run(move |l| settings::append_app_log(&d, l));
            }
            app.manage(Ctx { engine, db, settings_path, settings_block, status: Mutex::new(status), counters, history, history_tx, history_allowed, bench_path, bench_stop: Mutex::new(None) });
            if !crate::local_fixture::enabled() {
                spawn_disk_history_sampler(app.handle().clone());
                spawn_sys_history_sampler(app.handle().clone());
            }
            if !crate::local_fixture::enabled() {
                let _ = std::thread::Builder::new().name("mapio-bench-sweep".into()).spawn(|| { for s in crate::bench::sweep_stale() { eprintln!("bench sweep: {s:?}"); } });
                spawn_collector(app.handle().clone(), tx);
            }
            spawn_emitter(app.handle().clone());
            if !display_mode {
                if let (Ok(show), Ok(quit)) = (
                    MenuItem::with_id(app, "show", "Show MapIO", true, None::<&str>),
                    MenuItem::with_id(app, "quit", "Quit", true, None::<&str>),
                ) {
                    if let Ok(menu) = Menu::with_items(app, &[&show, &quit]) {
                        let _ = TrayIconBuilder::with_id("mapio-tray")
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
                            .build(app);
                    }
                }
            }
            crate::local_fixture::trace("linux.setup.complete");
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "cell" && matches!(event, WindowEvent::Destroyed) {
                let _ = window.app_handle().emit("cell-window-closed", ());
            }
            if window.label() == "main" {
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
            ui_log,
            crate::assistant_service::assistant_settings,
            crate::assistant_service::assistant_discover_models,
            crate::assistant_service::assistant_discover_local_models,
            crate::assistant_service::assistant_discover_providers,
            crate::assistant_service::assistant_external_quiescence_required,
            crate::assistant_service::assistant_ack_external_quiescence,
            crate::assistant_service::assistant_model_destination,
            crate::assistant_service::assistant_download_model,
            crate::assistant_service::assistant_cancel_download,
            crate::assistant_service::assistant_download_runtime,
            crate::assistant_service::assistant_set_api_key,
            crate::assistant_service::assistant_has_api_key,
            crate::assistant_service::assistant_save_settings,
            crate::assistant_service::assistant_history_list,
            crate::assistant_service::assistant_history_load,
            crate::assistant_service::assistant_history_delete,
            crate::assistant_service::assistant_send,
            crate::assistant_service::assistant_proposal_approve,
            crate::assistant_service::assistant_proposal_discard,
            crate::assistant_service::assistant_proposals_clear,
            crate::assistant_service::assistant_cancel,
            crate::assistant_service::assistant_unload,
            crate::assistant_window::assistant_open_window,
            crate::assistant_window::assistant_close_window,
            status,
            health,
            set_scope,
            set_view,
            children,
            rankings,
            rankings_all,
            history_frame,
            disk_history,
            timeline,
            series,
            search,
            get_settings,
            set_settings,
            noise_presets,
            get_filters,
            set_filters,
            reset_session,
            drives,
            fs_list,
            fs_dir_sizes,
            open_path,
            reveal_path,
            show_properties,
            proc_icon,
            notify,
            set_background_needs,
            end_process,
            protected_processes,
            tuning_report,
            linux_memory_snapshot,
            linux_gpu_snapshot,
            linux_gpu_adapters,
            display_autostart_get,
            display_autostart_set,
            linux_disk_snapshot,
            block_disks,
            physical_disks,
            drive_stack,
            bench_is_win11_plus,
            crate::drive_prep::drive_prep_info,
            crate::drive_prep::drive_prep_clean,
            crate::drive_prep::drive_prep_format,
            history_state,
            sys_history,
            sys_proc_history,
            history_compact,
            bench_engine_status,
            bench_physical_cores,
            bench_raw_identity,
            erase_options,
            secure_erase,
            format_markers,
            verify_and_bring_online,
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
            bench_series,
            crate::export_save::save_export,
            save_series_csv,
            bench_series_path,
            bench_compare,
            bench_delete,
            probe_drive,
            phison_info_read,
            probe_purge_preflight,
            quit,
        ])
        .build(tauri::generate_context!())
        .expect("error while building MapIO")
        .run(|app, event| {
            if let tauri::RunEvent::Ready = &event { crate::local_fixture::trace("tauri.ready"); }
            if let tauri::RunEvent::Exit = event {
                crate::local_fixture::trace("tauri.exit");
                if let Some(assistant) = app.try_state::<crate::assistant_service::AssistantService>() { assistant.shutdown(); }
                if let Some(ctx) = app.try_state::<Ctx>() {
                    let ended = { let g = ctx.bench_stop.lock(); if let Some(s) = g.as_ref() { s.store(true, std::sync::atomic::Ordering::Relaxed); } g.as_ref().is_none_or(|s| crate::bench::wait_for_worker_exit(s, std::time::Duration::from_secs(20))) };
                    if !ended { eprintln!("mapio: the running test did not end within 20 s of exit; a file it wrote may remain until the next start's sweep"); }
                    if ctx.history_allowed { history::mark_clean_exit(&ctx.db); }
                }            }
        });
}

#[cfg(test)]
mod e18_health {
    /// Ignored hardware test. Reads SMART only after checking the configured fixture serial; it does not write to a drive.
    #[test]
    #[ignore = "hardware: reads SMART from a specific fixture device"]
    fn live_health_reads_the_e18_test_drive_only() {
        let serial = std::fs::read_to_string("/sys/block/nvme1n1/device/serial").expect("nvme1n1 serial").trim().to_string();
        assert_eq!(serial, "TESTSERIAL0000000002", "refusing: nvme1n1 does not match the fixture serial");
        match super::read_health("nvme1") {
            Ok(v) => {
                assert!(v.temp_c > 0.0 && v.temp_c < 120.0, "temperature {} C is not a drive reading", v.temp_c);
                assert!(v.spare_pct <= 100.0 && v.used_pct <= 255.0);
            }
            Err(note) => assert_eq!(note, crate::linux_disk::NEEDS_ADMIN_REASON, "the only acceptable refusal here is the admin one, got: {note}"),
        }
    }
}

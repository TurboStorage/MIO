use mapio_lib::bench::{self, BenchConfig, BenchEvent, BenchRun};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[cfg(unix)]
mod signal_guard {
    use std::sync::{
        atomic::{AtomicBool, AtomicI32, Ordering},
        Arc,
    };
    use std::thread::JoinHandle;
    use std::time::Duration;

    static SIGNAL_HIT: AtomicBool = AtomicBool::new(false);
    static SIGNAL_NUM: AtomicI32 = AtomicI32::new(0);

    extern "C" fn handle_signal(sig: libc::c_int) {
        SIGNAL_NUM.store(sig, Ordering::Relaxed);
        SIGNAL_HIT.store(true, Ordering::SeqCst);
    }

    pub struct SignalGuard {
        done: Arc<AtomicBool>,
        watcher: Option<JoinHandle<()>>,
    }

    impl SignalGuard {
        pub fn install(stop: Arc<AtomicBool>) -> Self {
            SIGNAL_HIT.store(false, Ordering::SeqCst);
            SIGNAL_NUM.store(0, Ordering::Relaxed);
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = handle_signal as *const () as usize;
                libc::sigemptyset(&mut sa.sa_mask);
                // No SA_RESTART so blocking syscalls wake up promptly. SA_RESETHAND: the first signal asks for a clean
                // stop; a second Ctrl+C gets the default action and kills a run stuck in fsync or a hung device.
                sa.sa_flags = libc::SA_RESETHAND;
                libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
                libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
            }
            let done = Arc::new(AtomicBool::new(false));
            let d2 = done.clone();
            let watcher = std::thread::Builder::new()
                .name("mapio-sigwatch".into())
                .spawn(move || {
                    while !d2.load(Ordering::Relaxed) {
                        if SIGNAL_HIT.load(Ordering::Acquire) {
                            stop.store(true, Ordering::Release);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                })
                .ok();
            Self { done, watcher }
        }

        pub fn triggered_signal(&self) -> Option<i32> {
            let sig = SIGNAL_NUM.load(Ordering::Relaxed);
            (SIGNAL_HIT.load(Ordering::Acquire) && sig > 0).then_some(sig)
        }
    }

    /// Unix cleans up in the main thread after the run; the console handler exists only on Windows.
    pub fn note_cleanup(_roots: &[String]) {}
    pub fn run_finished() {}

    impl Drop for SignalGuard {
        fn drop(&mut self) {
            self.done.store(true, Ordering::Relaxed);
            if let Some(h) = self.watcher.take() {
                let _ = h.join();
            }
        }
    }
}

/// Windows: Ctrl+C / Ctrl+Break ask the run to stop (it ends through its normal path, which puts a raw target's disk back
/// online). Console close, logoff and shutdown also stop it and then put any disk left offline back, because the system
/// ends the process soon after. A second Ctrl+C is left to the system (a run stuck on a hung device can still be killed;
/// the disk is then still offline: set it online in Disk Management or restart Windows).
#[cfg(windows)]
mod signal_guard {
    use std::sync::{
        atomic::{AtomicBool, AtomicI32, Ordering},
        Arc, OnceLock,
    };

    use mapio_lib::bench::console_stop::RunEnd;
    use std::sync::Mutex;

    static STOP: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    static HIT: AtomicI32 = AtomicI32::new(0);
    static RUN_END: RunEnd = RunEnd::new();
    static ROOTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

    #[link(name = "kernel32", kind = "raw-dylib")]
    extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }

    unsafe extern "system" fn handler(event: u32) -> i32 {
        // Every wait in the library's handler is bounded: the system ends the process about 5 s after a close event.
        let seen_before = HIT.swap(mapio_lib::bench::console_stop::hit_code(event), Ordering::SeqCst) != 0;
        let roots = ROOTS.lock().map(|r| r.clone()).unwrap_or_default();
        let (ret, lines) = mapio_lib::bench::console_stop::handle_console_event(
            event,
            seen_before,
            &roots,
            &mut || {
                if let Some(s) = STOP.get() {
                    s.store(true, Ordering::Release);
                }
            },
            &RUN_END,
            &mut |d| mapio_lib::bench::offline::restore_on_exit(d),
            &mut |r| mapio_lib::bench::console_stop::sweep_own_folders(r, std::process::id()),
        );
        for l in lines {
            eprintln!("mapio-bench: {l}");
        }
        ret
    }

    /// The folders this run may leave behind (the handler removes them if the run cannot).
    pub fn note_cleanup(roots: &[String]) {
        if let Ok(mut r) = ROOTS.lock() {
            *r = roots.to_vec();
        }
    }

    /// Called as soon as the run has returned and closed its file.
    pub fn run_finished() {
        RUN_END.mark_ended();
    }

    pub struct SignalGuard;
    impl SignalGuard {
        pub fn install(stop: Arc<AtomicBool>) -> Self {
            HIT.store(0, Ordering::SeqCst);
            let _ = STOP.set(stop.clone());
            unsafe { SetConsoleCtrlHandler(Some(handler), 1) };
            Self
        }
        pub fn triggered_signal(&self) -> Option<i32> {
            let s = HIT.load(Ordering::SeqCst);
            (s > 0).then_some(s)
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod signal_guard {
    use std::sync::{atomic::AtomicBool, Arc};
    pub struct SignalGuard;
    impl SignalGuard {
        pub fn install(_stop: Arc<AtomicBool>) -> Self {
            Self
        }
        pub fn triggered_signal(&self) -> Option<i32> {
            None
        }
    }
    pub fn note_cleanup(_roots: &[String]) {}
    pub fn run_finished() {}
}

/// Removes any `mapio-bench-<my_pid>-*` temp folders left under `roots` if a signal interrupted the run.
fn cleanup_own_temp_dirs(roots: &[String]) {
    let my_pid = std::process::id();
    for root in roots {
        if !root.is_empty() {
            let _ = bench::sweep_root(Path::new(root), &|pid| pid != my_pid);
        }
    }
}

/// `mapio-bench signal start|stop --name NAME [--control-dir DIR]`: sends the start or stop signal a run waits on (the
/// same signal another program sends). Returns the process exit code: 0 sent, 2 bad command line, 1 failed.
fn send_signal(args: &[String]) -> i32 {
    let usage = "usage: mapio-bench signal start|stop --name NAME [--control-dir DIR]";
    let which = match args.first().map(String::as_str) {
        Some("start") => bench::control::Signal::Start,
        Some("stop") => bench::control::Signal::Stop,
        _ => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let value = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
    let Some(name) = value("--name") else {
        eprintln!("{usage}");
        return 2;
    };
    let ctl = bench::control::StartControl { wait_limit_s: None, name, dir: value("--control-dir") };
    match bench::control::fire(&ctl, which) {
        Ok(()) => {
            println!("sent {} to '{}'", if which == bench::control::Signal::Start { "start" } else { "stop" }, ctl.name);
            0
        }
        Err(e) => {
            eprintln!("could not send the signal: {e}");
            1
        }
    }
}

/// Reads existing run-journal recovery records without importing them into history or touching a drive.
fn inspect_journals(args: &[String]) -> Result<String, String> {
    let mut root = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--journal-dir" if i + 1 < args.len() && root.is_none() => {
                root = Some(Path::new(&args[i + 1]).to_path_buf());
                i += 2;
            }
            "--help" | "-h" => return Err("usage: mapio-bench recover-journals --journal-dir DIR".into()),
            other => return Err(format!("unknown or incomplete recover-journals argument: {other}")),
        }
    }
    let Some(root) = root else {
        return Err("usage: mapio-bench recover-journals --journal-dir DIR".into());
    };
    let records = bench::recover_run_journals(&root)?;
    serde_json::to_string_pretty(&records).map_err(|e| format!("serialize recovered journals: {e}"))
}

/// A config saved by Notepad or Windows PowerShell 5.1 starts with a UTF-8 byte order mark; the app's --run-config reader
/// drops it, so the command line does too.
fn parse_config(raw: &str) -> serde_json::Result<BenchConfig> {
    serde_json::from_str(raw.trim_start_matches('\u{feff}'))
}

/// `--version` and `-V`: printed before any device work, so they never touch a drive.
fn is_version_flag(arg: &str) -> bool {
    matches!(arg, "--version" | "-V")
}

fn version_text() -> String {
    format!("mapio-bench {}", env!("CARGO_PKG_VERSION"))
}

/// Stack for the thread that runs the CLI. A run builds large plan and result values on the stack, and an
/// unoptimized build overflows the 1 MiB Windows main-thread stack on the first test.
const CLI_STACK_BYTES: usize = 64 * 1024 * 1024;

fn main() {
    let worker = std::thread::Builder::new().name("mapio-bench".into()).stack_size(CLI_STACK_BYTES).spawn(cli_main);
    match worker.map(|h| h.join()) {
        Ok(Ok(())) => {}
        Ok(Err(_)) => std::process::exit(101),
        Err(e) => {
            eprintln!("mapio-bench: could not start the CLI thread: {e}");
            std::process::exit(2);
        }
    }
}

fn output_json(value: &impl serde::Serialize) -> String {
    output_json_opt(value, false)
}

fn output_json_opt(value: &impl serde::Serialize, redact: bool) -> String {
    if !redact {
        return serde_json::to_string_pretty(value).unwrap_or_else(|e| {
            eprintln!("mapio-bench could not serialize the result: {e}");
            std::process::exit(1)
        });
    }
    let mut v = serde_json::to_value(value).unwrap_or_else(|e| {
        eprintln!("mapio-bench could not serialize the result: {e}");
        std::process::exit(1)
    });
    mapio_lib::redact::redact(&mut v);
    serde_json::to_string_pretty(&v).unwrap_or_else(|e| {
        eprintln!("mapio-bench could not serialize the result: {e}");
        std::process::exit(1)
    })
}

fn cli_main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| is_version_flag(a)) {
        println!("{}", version_text());
        std::process::exit(0);
    }
    // A journal inspection is deliberately read-only and dispatched before startup device recovery.
    if args.first().map(String::as_str) == Some("recover-journals") {
        match inspect_journals(&args[1..]) {
            Ok(json) => println!("{json}"),
            Err(e) => {
                eprintln!("mapio-bench: {e}");
                std::process::exit(2);
            }
        }
        return;
    }
    // Windows: a raw-write run that was killed leaves its disk offline and a marker. This only LOOKS (it never brings a disk
    // online) and prints what it finds, so the user can set the disk online in Disk Management.
    for l in bench::offline::startup_recovery() {
        eprintln!("{l}");
    }
    if args.first().map(String::as_str) == Some("format-check") {
        // MapIO's check of a disk left after a Format that may have changed its sector size: rescan, Identify serial, sector size; only a
        // pass brings it online and clears the marker. `format-check --serial <Get-Disk serial> --identify-serial <Identify serial> --sector-bytes <n>`
        let val = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
        // Linux: the marker names the drive and what was asked, so the serial is enough.
        #[cfg(not(windows))]
        {
            let Some(serial) = val("--serial") else {
                eprintln!("format-check needs --serial");
                std::process::exit(2);
            };
            match bench::offline::verify_and_bring_online(&serial) {
                Ok(t) => {
                    println!("{t}");
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("format-check: {e}");
                    std::process::exit(1);
                }
            }
        }
        #[cfg(windows)]
        {
        let (Some(serial), Some(ident), Some(bytes)) = (val("--serial"), val("--identify-serial"), val("--sector-bytes").and_then(|v| v.parse::<u32>().ok())) else {
            eprintln!("format-check needs --serial, --identify-serial and --sector-bytes");
            std::process::exit(2);
        };
        match bench::offline::run_format_check(&serial, &ident, bytes) {
            Ok(t) => {
                println!("{t}");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("format-check: {e}");
                std::process::exit(1);
            }
        }
        }
    }
    if args.first().map(String::as_str) == Some("phison-info") {
        // Read-only Phison E18 info page through the vendor tunnel, fixed bytes only. Off by default: the opt-in flag is
        // required before anything is opened. `phison-info --disk N --i-understand-vendor-command` (Windows PhysicalDriveN, Linux /dev/nvmeN).
        let disk = args.iter().position(|a| a == "--disk").and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<u32>().ok());
        let Some(disk) = disk else {
            eprintln!("phison-info needs --disk N and {}", mapio_lib::probe::phison_info::OPT_IN_FLAG);
            std::process::exit(2);
        };
        let opt_in = args.iter().any(|a| a == mapio_lib::probe::phison_info::OPT_IN_FLAG);
        match mapio_lib::probe::phison_info::run(disk, opt_in) {
            Ok(report) => {
                println!("{}", output_json(&report));
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("phison-info: {e}");
                std::process::exit(1);
            }
        }
    }
    if args.first().map(String::as_str) == Some("signal") {
        std::process::exit(send_signal(&args[1..]));
    }
    if args.first().map(String::as_str) == Some("engine-calibrate") {
        // Engine overhead floor: submit and reap cost with no device I/O. Prints JSON; refuses with a reason.
        let num = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
        let ops = num("--ops").and_then(|v| v.parse::<u64>().ok()).unwrap_or(100_000);
        let batch = num("--batch").and_then(|v| v.parse::<u32>().ok()).unwrap_or(32);
        match bench::engine_calibrate::run(ops, batch) {
            Ok(s) => println!("{}", output_json(&s)),
            Err(e) => {
                eprintln!("engine-calibrate refused: {e}");
                std::process::exit(2);
            }
        }
        return;
    }
    if args.first().map(String::as_str) == Some("drive-profile") {
        let stop = Arc::new(AtomicBool::new(false));
        let _sig = signal_guard::SignalGuard::install(stop.clone());
        // Same order as a normal run: arguments are checked first (a bad command line never touches the collector), the
        // collector is paused (Linux), the run goes through its own quiet gate, and any run folder this process left
        // behind is swept at the end, also after a signal.
        let target = args.iter().position(|a| a == "--target").and_then(|i| args.get(i + 1)).cloned().unwrap_or_default();
        let plan_only = args.iter().any(|a| a == "--plan-only");
        // A command line that does not parse touches nothing (no collector pause, no sweep); run_cli prints why.
        let args_ok = bench::profile_cli::parse_args(&args[1..]).is_ok();
        #[cfg(target_os = "linux")]
        if !plan_only && args_ok {
            use mapio_lib::linux_pause::{describe, PauseOutcome};
            // The outcome is acted on, not dropped: a collector that is installed but did not confirm it stopped tracing
            // refuses the run here (the quiet gate refuses it again, and records the acknowledgement either way).
            let outcome = mapio_lib::linux_pause::pause_for_cli(Path::new(mapio_lib::linux_pause::COLLECTOR_SOCKET), 0, std::time::Duration::from_secs(5));
            if matches!(outcome, PauseOutcome::Unreachable(_) | PauseOutcome::PermissionDenied(_)) {
                eprintln!("mapio-bench: no drive profile started: {}", describe(&outcome));
                std::process::exit(3);
            }
        }
        // The sweep of the earlier runs' leftovers (a crashed or killed run's mapio-bench-* folder), also in the target
        // folders earlier drive profiles registered. Only folders of processes that are no longer running are removed.
        if !plan_only && args_ok {
            for s in bench::sweep_stale() {
                eprintln!("mapio-bench: sweep: {s:?}");
            }
        }
        if !target.is_empty() {
            signal_guard::note_cleanup(&[bench::profile_guard::normalize_target(&target, cfg!(windows))]);
        }
        let code = bench::profile_cli::run_cli(&args[1..], stop);
        signal_guard::run_finished();
        if !target.is_empty() {
            cleanup_own_temp_dirs(&[bench::profile_guard::normalize_target(&target, cfg!(windows))]);
        }
        std::process::exit(code);
    }
    if args.first().map(String::as_str) == Some("archive-report") {
        let mut ins = Vec::new();
        let mut out_md: Option<String> = None;
        let mut i = 1;
        // A bare path is an input too; an unknown flag or no input at all is refused, never read as an empty report.
        while i < args.len() {
            match args[i].as_str() {
                "--in" if i + 1 < args.len() => { ins.push(args[i + 1].clone()); i += 2; }
                "--out" if i + 1 < args.len() => { out_md = Some(args[i + 1].clone()); i += 2; }
                a if !a.starts_with("--") => { ins.push(a.to_string()); i += 1; }
                a => {
                    eprintln!("mapio-bench archive-report: unknown or incomplete argument {a}\nUsage: mapio-bench archive-report [--in] <drive_profile.json or folder> ... [--out <report.md>]");
                    std::process::exit(2);
                }
            }
        }
        if ins.is_empty() {
            eprintln!("mapio-bench archive-report: no input\nUsage: mapio-bench archive-report [--in] <drive_profile.json or folder> ... [--out <report.md>]");
            std::process::exit(2);
        }
        match bench::archive_report::load_entries_from_paths(&ins) {
            Ok(entries) => {
                let rep = bench::archive_report::summarize_archive(&entries);
                let md = bench::archive_report::to_markdown(&rep);
                if let Some(p) = out_md {
                    let _ = std::fs::write(&p, &md);
                }
                println!("{}", output_json(&rep));
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("mapio-bench archive-report: {e}");
                std::process::exit(2);
            }
        }
    }
    if args.first().map(String::as_str) == Some("copy-bench") {
        let stop = Arc::new(AtomicBool::new(false));
        let _sig = signal_guard::SignalGuard::install(stop.clone());
        let mut cfg = bench::copy_bench::CopyConfig::default();
        let bad = || -> ! {
            eprintln!("copy-bench expects --target PATH, --files COUNT, --bytes BYTES, --cache-state full|empty and --confirm-heavy-write");
            std::process::exit(2)
        };
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--target" if i + 1 < args.len() => { cfg.target = args[i + 1].clone(); i += 2; }
                "--files" if i + 1 < args.len() => { cfg.file_count = args[i + 1].parse().unwrap_or_else(|_| bad()); i += 2; }
                "--bytes" if i + 1 < args.len() => { cfg.total_bytes = args[i + 1].parse().unwrap_or_else(|_| bad()); i += 2; }
                "--cache-state" if i + 1 < args.len() => {
                    if !matches!(args[i + 1].as_str(), "full" | "empty") { bad(); }
                    cfg.cache_state = if args[i + 1] == "full" { bench::copy_bench::CopyCacheState::FullSaturated } else { bench::copy_bench::CopyCacheState::EmptyTrimmed };
                    i += 2;
                }
                "--confirm-heavy-write" => { cfg.confirm_heavy_write = true; i += 1; }
                _ => bad(),
            }
        }
        match bench::copy_bench::run_copy_cli(&cfg, &stop) {
            Ok(res) => {
                println!("{}", output_json(&res));
                std::process::exit(if res.completed { 0 } else { 1 });
            }
            Err(e) => {
                eprintln!("mapio-bench copy-bench: {e}");
                std::process::exit(2);
            }
        }
    }
    if args.first().map(String::as_str) == Some("drive-prep") {
        // Safe physical disk preparation CLI (Windows only):
        //   mapio-bench drive-prep clean  --disk N --serial <serial> --confirm ERASE
        //   mapio-bench drive-prep format --disk N --serial <serial> --confirm ERASE [--fs ntfs|exfat|fat32] [--label name] [--letter X]
        #[cfg(not(windows))]
        {
            eprintln!("mapio-bench drive-prep: currently Windows-only (diskpart).");
            std::process::exit(2);
        }
        #[cfg(windows)]
        {
            let action = args.get(1).map(String::as_str).unwrap_or("");
            let mut disk_num: Option<u32> = None;
            let mut serial = String::new();
            let mut confirm = String::new();
            let mut fs = String::from("ntfs");
            let mut label = String::from("MapIO-Test");
            let mut letter: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--disk" => { if i + 1 < args.len() { disk_num = args[i + 1].parse().ok(); i += 1; } }
                    "--serial" => { if i + 1 < args.len() { serial = args[i + 1].clone(); i += 1; } }
                    "--confirm" => { if i + 1 < args.len() { confirm = args[i + 1].clone(); i += 1; } }
                    "--fs" => { if i + 1 < args.len() { fs = args[i + 1].to_ascii_lowercase(); i += 1; } }
                    "--label" => { if i + 1 < args.len() { label = args[i + 1].clone(); i += 1; } }
                    "--letter" => { if i + 1 < args.len() { letter = Some(args[i + 1].clone()); i += 1; } }
                    _ => {}
                }
                i += 1;
            }
            let Some(n) = disk_num else {
                eprintln!("usage: mapio-bench drive-prep <clean|format> --disk N --serial <serial> --confirm ERASE [--fs ntfs|exfat|fat32] [--label name] [--letter X]");
                std::process::exit(2);
            };
            if confirm != "ERASE" {
                eprintln!("mapio-bench drive-prep: refused; pass --confirm ERASE to acknowledge destroying all data on {disk_name}.", disk_name = mapio_lib::bench::disk_label(n));
                std::process::exit(2);
            }
            let live_serial = match bench::physical_serial(n) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("mapio-bench drive-prep: refused ({e})");
                    std::process::exit(2);
                }
            };
            if serial.trim().is_empty() || live_serial.trim() != serial.trim() {
                eprintln!("mapio-bench drive-prep: refused; serial mismatch for {disk_name} (expected '{}', live '{}').", serial.trim(), live_serial.trim(), disk_name = mapio_lib::bench::disk_label(n));
                std::process::exit(2);
            }
            let script = if action == "clean" {
                format!("select disk {n}\nclean\nexit\n")
            } else if action == "format" {
                if !matches!(fs.as_str(), "ntfs" | "exfat" | "fat32") {
                    eprintln!("mapio-bench drive-prep: --fs must be ntfs, exfat, or fat32.");
                    std::process::exit(2);
                }
                let safe_label: String = label.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == ' ').take(32).collect();
                let label_part = if safe_label.trim().is_empty() { String::new() } else { format!(" label=\"{}\"", safe_label.trim()) };
                let assign_line = match letter.as_deref().map(|s| s.trim().trim_end_matches(':')).filter(|s| s.len() == 1 && s.chars().next().unwrap().is_ascii_alphabetic()) {
                    Some(ch) => format!("assign letter={}", ch.to_ascii_uppercase()),
                    None => "assign".into(),
                };
                format!("select disk {n}\nclean\nconvert gpt\ncreate partition primary\nformat fs={fs}{label_part} quick\n{assign_line}\nexit\n")
            } else {
                eprintln!("usage: mapio-bench drive-prep <clean|format> --disk N --serial <serial> --confirm ERASE [--fs ntfs|exfat|fat32] [--label name] [--letter X]");
                std::process::exit(2);
            };
            use std::io::Write;
            use std::process::{Command, Stdio};
            let mut child = Command::new("diskpart.exe").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap_or_else(|e| {
                eprintln!("mapio-bench drive-prep: could not launch diskpart.exe: {e}");
                std::process::exit(2);
            });
            if let Some(mut stdin) = child.stdin.take() { let _ = stdin.write_all(script.as_bytes()); }
            let out = child.wait_with_output().unwrap_or_else(|e| {
                eprintln!("mapio-bench drive-prep: diskpart failed: {e}");
                std::process::exit(2);
            });
            println!("{}", String::from_utf8_lossy(&out.stdout));
            if !out.status.success() {
                eprintln!("{}", String::from_utf8_lossy(&out.stderr));
                std::process::exit(1);
            }
            std::process::exit(0);
        }
    }
    if args.first().map(String::as_str) == Some("trim-effect") {
        // Opt-in TRIM-effect check (bench::trim_effect). A dry run by default: it prints the plan and writes nothing. With
        // --execute it creates one test file in --target (a folder), TRIMs it, waits, reads it back, and removes it.
        let stop = Arc::new(AtomicBool::new(false));
        let _sig = signal_guard::SignalGuard::install(stop.clone());
        let mut target = String::new();
        let mut size_bytes: u64 = bench::trim_effect::DEFAULT_SIZE_BYTES;
        let mut delay: Option<u64> = None;
        let mut execute = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--target" if i + 1 < args.len() => { target = args[i + 1].clone(); i += 2; }
                "--size-bytes" if i + 1 < args.len() => { size_bytes = args[i + 1].parse().unwrap_or(0); i += 2; }
                "--size-mb" if i + 1 < args.len() => { size_bytes = args[i + 1].parse::<u64>().ok().and_then(|m| m.checked_mul(1 << 20)).unwrap_or(0); i += 2; }
                "--delay-s" if i + 1 < args.len() => { delay = args[i + 1].parse().ok(); i += 2; }
                "--execute" => { execute = true; i += 1; }
                _ => { i += 1; }
            }
        }
        if target.is_empty() {
            eprintln!("usage: mapio-bench trim-effect --target <folder> [--size-bytes N | --size-mb N] [--delay-s 30] [--execute]");
            std::process::exit(2);
        }
        let plan = bench::trim_effect::plan(size_bytes, delay).unwrap_or_else(|e| {
            eprintln!("mapio-bench trim-effect: {e}");
            std::process::exit(2)
        });
        if !execute {
            println!("{}", serde_json::json!({ "dry_run": true, "target": target, "size_bytes": plan.size_bytes, "delay_s": plan.delay_s, "note": "nothing was written; add --execute to send the TRIM" }));
            std::process::exit(0);
        }
        match bench::trim_effect::run_trim_effect(Path::new(&target), &plan, &stop) {
            Ok(res) => {
                println!("{}", output_json(&res));
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("mapio-bench trim-effect: {e}");
                std::process::exit(2);
            }
        }
    }
    let mut config_path: Option<String> = None;
    let mut out_path: Option<String> = None;
    let mut drives: Vec<String> = Vec::new();
    let mut parallel = false;
    let mut redact = false;
    // Existing-file target: `--existing-file <path>` replaces the config's target (and its drive). It is read-only (a config
    // with a writing test is refused); `--contents-known-valid` is recorded as "declared by caller", never trusted.
    let mut existing_file: Option<String> = None;
    let mut contents_known_valid = false;
    let mut skip_quiet_gate = false;
    let mut acknowledge_nonquiet_file_target = false;
    // The folder trace names (replay_trace, record_trace) are inside; a config cannot set it.
    let mut trace_dir: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" | "-c" if i + 1 < args.len() => {
                config_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--out" | "-o" if i + 1 < args.len() => {
                out_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--drives" if i + 1 < args.len() => {
                drives = args[i + 1].split(',').map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).collect();
                i += 2;
            }
            "--existing-file" if i + 1 < args.len() => {
                existing_file = Some(args[i + 1].clone());
                i += 2;
            }
            "--trace-dir" if i + 1 < args.len() => {
                trace_dir = Some(args[i + 1].clone());
                i += 2;
            }
            "--contents-known-valid" => {
                contents_known_valid = true;
                i += 1;
            }
            "--skip-quiet-gate" => {
                skip_quiet_gate = true;
                i += 1;
            }
            "--acknowledge-nonquiet-file-target" => {
                acknowledge_nonquiet_file_target = true;
                i += 1;
            }
            "--parallel" => {
                parallel = true;
                i += 1;
            }
            "--redact" => {
                redact = true;
                i += 1;
            }
            "--health" if i + 1 < args.len() => {
                // Read only: the NVMe SMART / Health log as JSON.
                let disk: u32 = args[i + 1].parse().unwrap_or_else(|_| std::process::exit(2));
                match mapio_lib::purge::health_read(disk) {
                    Ok(h) => println!("{}", output_json(&h)),
                    Err(why) => {
                        println!("health log not read: {why}");
                        std::process::exit(1);
                    }
                }
                std::process::exit(0);
            }
            "--purge-preflight" if i + 1 < args.len() => {
                // Read only: Identify, the purge gate and the write cache state; sends no tunnel command.
                let disk: u32 = args[i + 1].parse().unwrap_or_else(|_| {
                    eprintln!("--purge-preflight needs a disk number");
                    std::process::exit(2);
                });
                let want = args.get(i + 2).map(String::as_str);
                match bench::physical_serial(disk) {
                    Ok(s) => println!("physical_info serial: {s:?}"),
                    Err(e) => println!("physical_info: {e}"),
                }
                match mapio_lib::purge::preflight(disk, want) {
                    Ok((id, verdict, vwc)) => {
                        println!("{id:#?}");
                        println!("purge gate: {}", match verdict { Ok(()) => "passes".to_string(), Err(e) => e });
                        println!("volatile write cache: {}", match vwc { Some(true) => "enabled", Some(false) => "disabled", None => "not read" });
                        match mapio_lib::purge::erase_options(disk) {
                            Ok(o) => {
                                for x in &o.options {
                                    println!("offered: {} ({}), estimate {}", x.label, x.command, x.estimate_s.map_or("none".into(), |s| format!("{s} s")));
                                }
                                for n in &o.not_offered {
                                    println!("not offered: {n}");
                                }
                            }
                            Err(e) => println!("erase options: {e}"),
                        }
                    }
                    Err(e) => {
                        println!("preflight failed: {e}");
                        std::process::exit(1);
                    }
                }
                std::process::exit(0);
            }
            "--help" | "-h" => {
                eprintln!("Usage: mapio-bench --config <bench-config.json> [--out <result.json>] [--redact] [--drives a,b,c [--parallel]] [--existing-file <path> [--contents-known-valid]] [--skip-quiet-gate | --acknowledge-nonquiet-file-target] [--trace-dir <folder>]");
                eprintln!("  --redact: take user names, folder and file paths, drive letters, serial numbers and process names out of the output JSON. The drive model, the firmware and the label you gave the run stay.");
                eprintln!("  --trace-dir: the folder replay and record trace names are inside (default: traces in MapIO's data folder).");
                eprintln!("  --skip-quiet-gate: explicit Windows-only waiver for read-only existing-file comparisons; recorded in the result.");
                eprintln!("  --acknowledge-nonquiet-file-target: after sampling, proceed past a failed quiet gate for a created file target only; all measured rows are flagged quiet_gate_failed.");
                std::process::exit(0);
            }
            other => {
                eprintln!("Unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }
    // Every failed request of the run is logged in a file beside the results (or the config), never capped.
    let log_dir = std::env::current_dir().map(|cwd| bench::cli_error_log_dir(out_path.as_deref().map(Path::new), config_path.as_deref().map(Path::new), &cwd)).ok();
    let cfg_raw = match config_path {
        Some(p) => std::fs::read_to_string(&p).unwrap_or_else(|e| {
            eprintln!("Failed to read {p}: {e}");
            std::process::exit(2);
        }),
        None => {
            use std::io::Read;
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s).unwrap_or_else(|e| {
                eprintln!("Failed to read stdin: {e}");
                std::process::exit(2);
            });
            s
        }
    };
    let mut cfg: BenchConfig = parse_config(&cfg_raw).unwrap_or_else(|e| {
        eprintln!("Invalid BenchConfig JSON: {e}");
        std::process::exit(2);
    });
    cfg.error_log_dir = log_dir;
    cfg.trace_dir = Some(match trace_dir {
        Some(d) => std::path::PathBuf::from(d),
        // The default folder is created only for a run that names a trace (on Linux it needs root).
        None if cfg.tests.iter().any(|t| t.replay_trace.is_some() || t.record_trace.is_some()) => bench::trace_path::host_trace_dir(&bench::profile_guard::data_dir()),
        None => bench::profile_guard::data_dir().join("traces"),
    });
    // the telemetry series goes beside --out (`<out stem>-telemetry/`); with no --out the run is refused before
    // any I/O when drive_telemetry is on.
    if cfg.drive_telemetry {
        cfg.telemetry_dir = out_path.as_deref().map(|p| bench::telemetry::dir_beside(Path::new(p)));
    }
    if contents_known_valid && existing_file.is_none() {
        eprintln!("--contents-known-valid only applies with --existing-file <path>.");
        std::process::exit(2);
    }
    if let Some(path) = existing_file {
        if !drives.is_empty() {
            eprintln!("--existing-file is a single run; it cannot be combined with --drives.");
            std::process::exit(2);
        }
        cfg.target = Some(bench::BenchTarget::ExistingFile { path, contents_known_valid });
        cfg.drive = String::new();
    }
    if skip_quiet_gate {
        if !cfg!(windows) {
            eprintln!("--skip-quiet-gate is available only on Windows.");
            std::process::exit(2);
        }
        if !matches!(cfg.target, Some(bench::BenchTarget::ExistingFile { .. })) {
            eprintln!("--skip-quiet-gate only applies to a read-only --existing-file run.");
            std::process::exit(2);
        }
        if cfg.tests.is_empty() || cfg.tests.iter().any(|test| test.read_pct != 100) {
            eprintln!("--skip-quiet-gate requires at least one 100% read row and no write rows.");
            std::process::exit(2);
        }
        cfg.skip_quiet_gate = true;
    }
    if acknowledge_nonquiet_file_target {
        if !cfg!(windows) {
            eprintln!("--acknowledge-nonquiet-file-target is available only on Windows.");
            std::process::exit(2);
        }
        if skip_quiet_gate || !drives.is_empty() {
            eprintln!("--acknowledge-nonquiet-file-target cannot be combined with --skip-quiet-gate or --drives.");
            std::process::exit(2);
        }
        if matches!(cfg.target, Some(bench::BenchTarget::Physical { .. } | bench::BenchTarget::ExistingFile { .. })) {
            eprintln!("--acknowledge-nonquiet-file-target is limited to a created file target; raw physical and existing-file targets are refused.");
            std::process::exit(2);
        }
        if cfg.tests.is_empty() {
            eprintln!("--acknowledge-nonquiet-file-target requires at least one test row.");
            std::process::exit(2);
        }
        cfg.acknowledge_nonquiet_file_target = true;
    }
    // Linux: tell the collector to stop tracing first, so the run record says whether it did. Done after the arguments are
    // checked, so a bad command line never touches the collector.
    #[cfg(target_os = "linux")]
    if cfg.tracking_active {
        eprintln!("mapio-bench: collector: pause skipped by tracking_active in the config");
    } else {
        mapio_lib::linux_pause::pause_for_cli(Path::new(mapio_lib::linux_pause::COLLECTOR_SOCKET), 0, std::time::Duration::from_secs(5));
    }
    #[cfg(windows)]
    if matches!(cfg.target, Some(bench::BenchTarget::Physical { .. })) && (cfg.sprandom || cfg.tests.iter().any(|t| t.read_pct < 100)) {
        eprintln!("mapio-bench: this raw write run sets the disk offline for the run and puts it back online at the end. Do not use the disk elsewhere (Disk Management, a VM, another tool) until it finishes.");
    }
    if !drives.is_empty() {
        // Several drives: one after another, or all at once with --parallel. Prints/writes the finished runs as a JSON array.
        let runs = Arc::new(parking_lot::Mutex::new(Vec::<BenchRun>::new()));
        let r2 = runs.clone();
        let emit: Arc<dyn Fn(BenchEvent) + Send + Sync> = Arc::new(move |ev| {
            if let BenchEvent::Group { index, drive, event, .. } = ev {
                match *event {
                    BenchEvent::Start { index: t, total, name } => eprintln!("[{drive}] [{}/{}] {}", t + 1, total, name),
                    BenchEvent::Done { run } | BenchEvent::Failed { run, .. } | BenchEvent::Stopped { run } => { eprintln!("[{drive}] {} (group member {index})", run.status); r2.lock().push(run); }
                    _ => {}
                }
            }
        });
        let stop = Arc::new(AtomicBool::new(false));
        let sig_guard = signal_guard::SignalGuard::install(stop.clone());
        let cleanup_roots = drives.clone();
        signal_guard::note_cleanup(&cleanup_roots);
        let result = mapio_lib::bench_group::run_group(cfg, drives, parallel, stop.clone(), emit);
        signal_guard::run_finished();
        // Whatever ended the run (an error, Ctrl+C, a normal end): the runs that finished are reported and written first, so
        // a disk left offline and the --out file are never lost behind an early exit.
        let mut all = runs.lock().clone();
        all.sort_by_key(|r| r.group.as_ref().map(|g| g.index).unwrap_or(0));
        let left_offline = report_run_errors(&all);
        if result.is_ok() || !all.is_empty() {
            let json = output_json_opt(&all, redact);
            match &out_path {
                Some(p) => mapio_lib::save_atomic_text(std::path::Path::new(&p), &json).unwrap_or_else(|e| { eprintln!("Failed to write {p}: {e}"); std::process::exit(1); }),
                None => println!("{json}"),
            }
        }
        if let Err(e) = result {
            cleanup_own_temp_dirs(&cleanup_roots);
            eprintln!("{e}");
            std::process::exit(sig_guard.triggered_signal().map_or(2, |s| 128 + s));
        }
        if let Some(sig) = sig_guard.triggered_signal() {
            cleanup_own_temp_dirs(&cleanup_roots);
            eprintln!("Interrupted by signal {sig}; cleaned up mapio-bench-* temp files.{}", if left_offline { " A disk was left offline (see above)." } else { "" });
            std::process::exit(128 + sig);
        }
        // The worst code of the group's runs: a refused run is 3, any other unfinished run or a disk left offline is 1.
        let code = if left_offline { 1 } else { all.iter().map(|r| bench::cli_exit_code(&r.status, r.disk_left_offline)).max().unwrap_or(0) };
        std::process::exit(code);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let sig_guard = signal_guard::SignalGuard::install(stop.clone());
    let cleanup_roots = vec![cfg.drive.clone()];
    let done = Arc::new(parking_lot::Mutex::new(None::<BenchRun>));
    let d2 = done.clone();
    signal_guard::note_cleanup(&cleanup_roots);
    bench::run(cfg, stop.clone(), move |ev| match ev {
        BenchEvent::Start { index, total, name } => eprintln!("[{}/{}] {}", index + 1, total, name),
        BenchEvent::Done { run } | BenchEvent::Failed { run, .. } | BenchEvent::Stopped { run } => {
            *d2.lock() = Some(run);
        }
        _ => {}
    });
    signal_guard::run_finished();
    let _ = stop.load(Ordering::Relaxed);
    let Some(run) = done.lock().take() else {
        // Interrupted before the run could report (or it ended without a final event): say so and leave, no panic.
        for l in bench::offline::drain_failures() {
            eprintln!("mapio-bench: {l}");
        }
        if let Some(sig) = sig_guard.triggered_signal() {
            cleanup_own_temp_dirs(&cleanup_roots);
            eprintln!("Interrupted by signal {sig} before the run reported; cleaned up mapio-bench-* temp files.");
            std::process::exit(128 + sig);
        }
        eprintln!("Benchmark ended without a result.");
        std::process::exit(1);
    };
    // The run is written and its problems printed before any signal exit: an interrupted run still says if its disk was left offline.
    let json = output_json_opt(&run, redact);
    if let Some(p) = out_path {
        mapio_lib::save_atomic_text(std::path::Path::new(&p), &json).unwrap_or_else(|e| {
            eprintln!("Failed to write {p}: {e}");
            std::process::exit(1);
        });
    } else {
        println!("{json}");
    }
    let left_offline = report_run_errors(std::slice::from_ref(&run));
    if let Some(sig) = sig_guard.triggered_signal() {
        cleanup_own_temp_dirs(&cleanup_roots);
        eprintln!("Interrupted by signal {sig}; cleaned up mapio-bench-* temp files.{}", if left_offline { " The disk was left offline (see above)." } else { "" });
        std::process::exit(128 + sig);
    }
    // A refused run (status `refused: <reason>`, no test started) exits 3; any other end that is not completed exits 1.
    let code = bench::cli_exit_code(&run.status, left_offline);
    if code != 0 {
        eprintln!("mapio-bench: run {}", run.status);
        std::process::exit(code);
    }
}

/// Prints every run's error text (a completed run can carry one: a disk that could not be put back online) and the restore
/// failures nobody was around to see. True when a disk was left offline: the exit code must then be non-zero.
fn report_run_errors(runs: &[BenchRun]) -> bool {
    for r in runs {
        if let Some(err) = &r.error {
            eprintln!("{}: {err}", if r.status == "completed" { "Benchmark finished with a problem" } else { "Benchmark failed" });
        }
    }
    for l in bench::offline::drain_failures() {
        eprintln!("mapio-bench: {l}");
    }
    runs.iter().any(|r| r.disk_left_offline)
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn recover_journals_cli_returns_fixture_records_as_json_without_mutating_them() {
        let root = std::env::temp_dir().join(format!("mapio-cli-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let journal = root.join("run-44.jsonl");
        let fixture = b"{\"kind\":\"started\",\"id\":44,\"started_ms\":1,\"drive\":\"fixture\",\"label\":\"fixture\",\"seed\":null,\"settings\":{}}\n";
        std::fs::write(&journal, fixture).unwrap();
        let got = inspect_journals(&["--journal-dir".into(), root.display().to_string()]).unwrap();
        let records: serde_json::Value = serde_json::from_str(&got).unwrap();
        assert_eq!(records[0]["id"], 44);
        assert_eq!(records[0]["outcome"], "interrupted");
        assert_eq!(std::fs::read(&journal).unwrap(), fixture);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recover_journals_cli_requires_an_explicit_directory() {
        assert!(inspect_journals(&[]).unwrap_err().contains("--journal-dir DIR"));
    }

    #[test]
    fn version_flags_are_recognised_and_print_the_package_version() {
        assert!(is_version_flag("--version"));
        assert!(is_version_flag("-V"));
        assert!(!is_version_flag("-v"));
        assert!(!is_version_flag("--verbose"));
        assert!(!is_version_flag("--version=1"));
        assert_eq!(version_text(), format!("mapio-bench {}", env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn redact_strips_local_identifiers_and_preserves_metrics() {
        let sample = serde_json::json!({
            "schema_version": 3,
            "format_version": 2,
            "drive_serial_hash": "8f51ea03bb54",
            "journal_file": "C:\\Users\\Alice\\AppData\\Local\\run-1.jsonl",
            "manifest": {
                "target_path_hash": "deadbeef",
                "started_by": { "source": "env", "value": "Alice" },
                "launched_from": "C:\\Users\\Alice\\bin\\mapio-bench.exe",
                "parent_process": "pwsh.exe",
                "start_control": "cli",
                "firmware": "EIFG31.3"
            },
            "results": [{
                "name": "4 KiB read",
                "mbps": 1404221770.3,
                "series_file_dir": "C:\\Users\\Alice\\AppData\\Local\\series",
                "note": "path /home/alice/runs/r.json"
            }]
        });
        let redacted = output_json_opt(&sample, true);
        assert!(!redacted.contains("Alice"));
        assert!(!redacted.contains("alice"));
        assert!(!redacted.contains("8f51ea03bb54"));
        assert!(!redacted.contains("deadbeef"));
        assert!(!redacted.contains("journal_file"));
        assert!(!redacted.contains("series_file_dir"));
        assert!(!redacted.contains("launched_from"));
        assert!(!redacted.contains("parent_process"));
        assert!(!redacted.contains("start_control"));
        let v: serde_json::Value = serde_json::from_str(&redacted).unwrap();
        assert_eq!(v["schema_version"], 3);
        assert_eq!(v["manifest"]["started_by"]["value"], "[redacted]");
        assert_eq!(v["manifest"]["firmware"], "EIFG31.3");
        assert_eq!(v["results"][0]["mbps"], 1404221770.3);
        assert_eq!(v["results"][0]["note"], "path [path]");
    }
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn a_config_with_a_byte_order_mark_is_read() {
        let raw = "\u{feff}{\"drive\": \"G:\", \"size_mb\": 1024, \"secs\": 5, \"label\": \"bom\", \"tests\": []}";
        assert_eq!(super::parse_config(raw).expect("BOM config").size_mb, 1024);
        assert!(super::parse_config("\u{feff}\u{feff}x").is_err());
    }

    use std::sync::{atomic::AtomicBool, Arc};

    /// A second SIGINT must kill a hung run: after the first one the handler is back to the default action.
    #[test]
    fn first_signal_stops_cleanly_and_resets_the_handler_for_the_second() {
        let stop = Arc::new(AtomicBool::new(false));
        let guard = super::signal_guard::SignalGuard::install(stop.clone());
        unsafe { libc::raise(libc::SIGINT) };
        assert_eq!(guard.triggered_signal(), Some(libc::SIGINT));
        let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::sigaction(libc::SIGINT, std::ptr::null(), &mut old) }, 0);
        assert_eq!(old.sa_sigaction, libc::SIG_DFL, "SA_RESETHAND: the second SIGINT takes the default action");
    }
}

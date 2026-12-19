//! mapio-collector: privileged Linux helper. Traces read/write syscalls with bpftrace and streams events
//! to the MapIO desktop over a root-owned unix socket (group-readable, desktop verifies peer uid 0).
//!
//! Usage: mapio-collector [--socket PATH] [--group NAME] [--source auto|core|bpftrace|fanotify|stdin] [--bpf-obj PATH] [--owner-uid UID]
//! `--source stdin` reads trace lines from stdin (fixtures and diagnostics) and needs no tracing rights.
//! bpftrace is taken only from a fixed allowlist of absolute paths (never PATH); without a trusted one the helper
//! exits with status 78 and systemd does not restart it. `auto` tries CO-RE eBPF, then bpftrace, then fanotify (which
//! reports no byte counts) and prints which one it runs and why the earlier ones were refused. A bpftrace that is
//! trusted but does not attach at startup is refused too, so `auto` moves on to fanotify.

#[cfg(not(target_os = "linux"))]
fn main() { eprintln!("mapio-collector runs on Linux only"); std::process::exit(2); }

#[cfg(target_os = "linux")]
fn main() {
    use mapio_lib::linux_collector_kill::verify_owner;
    use mapio_lib::linux_collector::{accept_loop_owned, bind_private_socket, choose_auto, housekeeping, lookup_gid, probe_bpftrace, pump, resolve_trusted_exe, trace_forever, AutoSource, Hub, TraceCfg, BPFTRACE_ALLOWLIST};
    use mapio_lib::linux_collector_core::{core_available, trace_core_forever};
    use mapio_lib::linux_fanotify::{probe as fanotify_probe, trace_fanotify_forever};
    use std::{io::BufReader, os::unix::fs::FileTypeExt, path::Path, sync::{atomic::AtomicBool, Arc}, time::Duration};

    /// sysexits EX_CONFIG: configuration is wrong; the unit lists it in RestartPreventExitStatus.
    const EX_CONFIG: i32 = 78;

    let mut socket = "/run/mapio/collector.sock".to_string();
    let mut group = "mapio".to_string();
    let mut source = "auto".to_string();
    let mut bpf_obj: Option<String> = None;
    // The desktop user whose processes a kill request may end (--owner-uid). Unset, every kill request is refused.
    let mut owner_uid: Option<u32> = None;
    // The account name the drop-in records for that uid (--owner-name). Both are needed; the name is re-checked at startup.
    let mut owner_name: Option<String> = None;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match (args[i].as_str(), args.get(i + 1)) {
            ("--socket", Some(v)) => { socket = v.clone(); i += 2; }
            ("--group", Some(v)) => { group = v.clone(); i += 2; }
            ("--source", Some(v)) => { source = v.clone(); i += 2; }
            ("--bpf-obj", Some(v)) => { bpf_obj = Some(v.clone()); i += 2; }
            ("--owner-name", Some(v)) => { owner_name = Some(v.clone()); i += 2; }
            ("--owner-uid", Some(v)) => {
                match v.parse::<u32>() {
                    Ok(0) | Err(_) => { eprintln!("--owner-uid needs the numeric uid of the desktop user (not 0)"); std::process::exit(2); }
                    Ok(uid) => owner_uid = Some(uid),
                }
                i += 2;
            }
            _ => { eprintln!("Usage: mapio-collector [--socket PATH] [--group NAME] [--source auto|core|bpftrace|fanotify|stdin] [--bpf-obj PATH] [--owner-uid UID]"); std::process::exit(2); }
        }
    }
    if !matches!(source.as_str(), "auto" | "core" | "bpftrace" | "fanotify" | "stdin") {
        eprintln!("unknown source {source}");
        std::process::exit(2);
    }
    // SAFETY: geteuid has no preconditions.
    if source != "stdin" && unsafe { libc::geteuid() } != 0 {
        eprintln!("mapio-collector needs root to trace; run it from the systemd service");
        std::process::exit(1);
    }

    enum Backend {
        Stdin,
        Core(std::path::PathBuf),
        Bpftrace(std::path::PathBuf),
        Fanotify,
    }

    let path = Path::new(&socket);
    let own = std::process::id();
    let proc_root = Path::new("/proc");
    let backend = match source.as_str() {
        "stdin" => Backend::Stdin,
        "core" => match core_available(bpf_obj.as_deref()) {
            Ok(obj) => Backend::Core(obj),
            Err(e) => {
                eprintln!("refusing to run: CO-RE eBPF not available: {e}");
                std::process::exit(EX_CONFIG);
            }
        },
        "bpftrace" => match resolve_trusted_exe(&BPFTRACE_ALLOWLIST, 0) {
            Ok(p) => Backend::Bpftrace(p),
            Err(e) => { eprintln!("refusing to run: {e}"); std::process::exit(EX_CONFIG); }
        },
        "fanotify" => match fanotify_probe() {
            Ok(()) => Backend::Fanotify,
            Err(e) => { eprintln!("refusing to run: {e}"); std::process::exit(EX_CONFIG); }
        },
        _ => {
            // Probed in order; a later source is probed only when the earlier ones are refused.
            let core = core_available(bpf_obj.as_deref());
            let core_probe = core.as_ref().map(|_| ()).map_err(|e| e.clone());
            let mut bpftrace_path = None;
            // A trusted binary is not enough: it must also attach (READY and the collector's own read and write), so a
            // bpftrace that starts but cannot attach is refused here and auto falls through to fanotify.
            let bpftrace_probe = || -> Result<(), String> {
                let p = resolve_trusted_exe(&BPFTRACE_ALLOWLIST, 0)?;
                let canary = path.parent().unwrap_or(Path::new("/run/mapio")).to_path_buf();
                let _ = std::fs::create_dir_all(&canary);
                probe_bpftrace(TraceCfg::bpftrace(p.clone(), canary), proc_root, own).map_err(|e| format!("bpftrace did not attach: {e}"))?;
                bpftrace_path = Some(p);
                Ok(())
            };
            match choose_auto(core_probe, bpftrace_probe, fanotify_probe) {
                Ok((AutoSource::Core, line)) => { eprintln!("{line}"); Backend::Core(core.expect("core was probed")) }
                Ok((AutoSource::Bpftrace, line)) => { eprintln!("{line}"); Backend::Bpftrace(bpftrace_path.expect("bpftrace was probed")) }
                Ok((AutoSource::Fanotify, line)) => { eprintln!("{line}"); Backend::Fanotify }
                Err(e) => { eprintln!("refusing to run: {e}"); std::process::exit(EX_CONFIG); }
            }
        }
    };

    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_socket() { let _ = std::fs::remove_file(path); }
        else { eprintln!("{socket} exists and is not a socket; refusing to replace it"); std::process::exit(1); }
    }
    // Group-readable when the group exists; otherwise root-only. Bound in a private directory and renamed into place.
    let gid = lookup_gid(&group);
    if gid.is_none() { eprintln!("group {group} not found; socket stays root-only"); }
    let listener = bind_private_socket(path, if gid.is_some() { 0o660 } else { 0o600 }, gid)
        .unwrap_or_else(|e| { eprintln!("cannot bind {socket}: {e}"); std::process::exit(1); });

    // The owner is trusted only while the uid still has the recorded name and is in an admin group. Otherwise every
    // kill request is refused, and the reason is logged.
    let uid_min = mapio_lib::linux_collector_kill::read_uid_min();
    let owner = match (owner_uid, owner_name.as_deref()) {
        (Some(uid), Some(name)) => match verify_owner(uid, name, mapio_lib::linux_collector_kill::account_name, mapio_lib::linux_collector_kill::in_admin_group) {
            Ok(()) => Some(mapio_lib::linux_collector_kill::Owner { uid, name: name.to_string() }),
            Err(why) => { eprintln!("refusing every cross-user kill: owner {name} (uid {uid}): {why}"); None }
        },
        (Some(uid), None) => { eprintln!("refusing every cross-user kill: --owner-uid {uid} needs --owner-name"); None }
        (None, _) => None,
    };
    let hub = Arc::new(Hub::default());
    { let hub = hub.clone(); std::thread::spawn(move || accept_loop_owned(listener, hub, gid, owner, mapio_lib::linux_collector_kill::recheck_owner, uid_min)); }
    { let hub = hub.clone(); std::thread::spawn(move || housekeeping(hub, Duration::from_secs(1), Arc::new(AtomicBool::new(false)))); }
    // Block latency and size (CAP-04-014): its own loop, traced only while a desktop is connected and not paused. A
    // termination signal stops it first, so its tracefs instance is removed, then this process exits.
    if source != "stdin" {
        mapio_lib::linux_blk_trace::install_exit_handlers();
        let blk_hub = hub.clone();
        std::thread::spawn(move || mapio_lib::linux_blk_trace::run(blk_hub));
        let socket_path = path.to_path_buf();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(200));
            if mapio_lib::linux_blk_trace::exit_requested() {
                let t = std::time::Instant::now();
                while !mapio_lib::linux_blk_trace::finished() && t.elapsed() < Duration::from_secs(5) { std::thread::sleep(Duration::from_millis(50)); }
                let _ = std::fs::remove_file(&socket_path);
                std::process::exit(0);
            }
        });
    }
    match backend {
        Backend::Stdin => { hub.set_attached(); pump(BufReader::new(std::io::stdin()), &hub, proc_root, own) }
        Backend::Core(obj) => trace_core_forever(&obj, &hub, proc_root, own, &AtomicBool::new(false)),
        Backend::Fanotify => trace_fanotify_forever(&hub, proc_root, own, &AtomicBool::new(false)),
        // Trace only while a desktop is connected and not paused: bpftrace costs about a core on a busy system.
        Backend::Bpftrace(program) => trace_forever(&TraceCfg::bpftrace(program, path.parent().unwrap_or(Path::new("/run/mapio")).to_path_buf()), &hub, proc_root, own, &AtomicBool::new(false)),
    }
    let _ = std::fs::remove_file(path);
}

//! Submit, reap and engine-variant knobs (build list items 4 to 7): the pure rules that decide whether a row can run,
//! shared by Windows and Linux so the refusal reasons are the same on both systems and unit-testable on either.

use super::spec::{Engine, LoopMode, PollMode, Tuning};

/// The operating system a row would run on. Passed in (not `cfg!`) so both systems' rules are tested on every build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoOs {
    Windows,
    Linux,
}

/// The completion batch a worker takes per wait when Reap max is left at 0 (the default). It is a default, not a cap: a
/// user's Reap max is taken as set, and the worker sizes its completion buffer by the requests it has in flight.
pub const DEFAULT_REAP_MAX: u32 = 64;

/// Why a row with these io knobs cannot run, or None when it can. `qd` is the queue depth per thread; `sync` is the
/// blocking QD1 path (no ring, no port); `unbuffered` is the caching choice (polled completion needs direct I/O).
pub fn io_knobs_refusal(t: &Tuning, qd: u32, sync: bool, unbuffered: bool, os: IoOs) -> Option<String> {
    if t.loop_mode == LoopMode::Lookaside && (t.submit_batch > 0 || t.reap_min > 1 || t.reap_max > 0 || t.poll != PollMode::None) {
        return Some("Loop = lookaside submits one request and looks for completions without waiting (DiskSpd's loop), so the submit batch, reap and poll knobs do not apply to it. Use the batch loop, or set those knobs to their defaults.".into());
    }
    if t.engine == Engine::Ioring && os == IoOs::Linux {
        return Some("Engine = IoRing is Windows only: Linux already runs io_uring as its engine. Use the native engine.".into());
    }
    if t.engine == Engine::Ioring && sync {
        // The blocking QD1 path has no ring, so it would run plain sync I/O under an IoRing label. Refused, not substituted.
        return Some("Engine = IoRing needs a ring: the blocking QD1 path has no queue. Raise the queue depth or use the native engine.".into());
    }
    if matches!(t.engine, Engine::Libaio | Engine::Preadv2) && os == IoOs::Windows {
        return Some(format!("Engine = {} is Linux only: Windows has no such submission interface. Use the native engine.", engine_name(t.engine)));
    }
    if t.engine == Engine::Libaio {
        if sync {
            return Some("Engine = libaio needs a queue: the blocking QD1 path has none. Raise the queue depth or use the native engine.".into());
        }
        if !unbuffered {
            // Kernel AIO runs a buffered request inside the submit call, so nothing would be queued: refused, not substituted.
            return Some("Engine = libaio needs unbuffered (O_DIRECT) I/O: a buffered request runs inside the submit call, so nothing is queued. Turn the buffered setting off or use the native engine.".into());
        }
        if t.registered {
            return Some("Registered buffers are io_uring only: Engine = libaio cannot register them. Turn registration off or use the native engine.".into());
        }
        if matches!(t.poll, PollMode::Iopoll | PollMode::Sqpoll) {
            return Some("Poll = iopoll or sqpoll is io_uring only: Engine = libaio has no polled or kernel-polled ring. Use spin or none.".into());
        }
    }
    if t.engine == Engine::Preadv2 && !sync {
        return Some("Engine = preadv2 is the blocking path: one request in flight per thread, so it runs at queue depth 1 only. Set queue depth 1 (with the blocking QD1 path on), or use Engine = libaio for a deeper queue.".into());
    }
    if rwf_flags(t).is_none() && (t.rwf_hipri || t.rwf_dsync || t.rwf_nowait) {
        return Some("The RWF flags (hipri, dsync, nowait) belong to Engine = preadv2: turn them off or choose preadv2.".into());
    }
    if t.engine == Engine::Preadv2 && t.rwf_nowait && !unbuffered {
        return Some("RWF_NOWAIT on buffered I/O returns EAGAIN whenever a read would wait for the page cache: turn unbuffered on with it, or turn RWF_NOWAIT off.".into());
    }
    if t.registered {
        if sync {
            return Some("Registered buffers need a ring: the blocking QD1 path has none. Raise the queue depth or turn registration off.".into());
        }
        let ring = match os {
            IoOs::Windows => t.engine == Engine::Ioring,
            IoOs::Linux => true,
        };
        if !ring {
            return Some("Registered buffers on Windows exist only on IoRing: set Engine = IoRing, or turn registration off (IOCP has no registration).".into());
        }
    }
    match t.poll {
        PollMode::None => {}
        PollMode::Spin => {
            if sync {
                return Some("Poll = spin needs a completion port: the blocking QD1 path has none. Raise the queue depth or turn polling off.".into());
            }
        }
        PollMode::Iopoll | PollMode::Sqpoll => {
            if os == IoOs::Windows {
                return Some("Poll = iopoll or sqpoll is Linux only (io_uring). Windows has no polled completion or kernel submit thread in IOCP or IoRing: use spin or none.".into());
            }
            if sync {
                return Some("Poll = iopoll or sqpoll needs io_uring: the blocking QD1 path does not use it. Raise the queue depth or turn polling off.".into());
            }
            if !unbuffered {
                return Some("Poll = iopoll or sqpoll needs unbuffered (direct) I/O: a buffered file cannot be polled. Turn the buffered setting off or polling off.".into());
            }
        }
    }
    if t.submit_batch > 0 {
        if sync {
            return Some("Submit batch does nothing on the blocking QD1 path (no submissions queue). Use the port path or set it to 0.".into());
        }
        if t.submit_batch > qd {
            return Some(format!("Submit batch {} is larger than the queue depth {qd}: a batch that large never fills. Use a batch no larger than the queue depth.", t.submit_batch));
        }
    }
    let max = if t.reap_max == 0 { DEFAULT_REAP_MAX } else { t.reap_max };
    if t.reap_min > max {
        return Some(format!("Reap min {} is above reap max {max}: no wait could ever return enough completions. Lower reap min or raise reap max.", t.reap_min));
    }
    if t.reap_min > qd {
        return Some(format!("Reap min {} is above the queue depth {qd}: fewer requests than that are ever in flight. Lower reap min.", t.reap_min));
    }
    if sync && (t.reap_min > 1 || t.reap_max > 0) {
        return Some("Reap min and reap max do nothing on the blocking QD1 path (no completion batch). Use the port path or leave them at 0.".into());
    }
    None
}

/// What this system can build for the engine kinds that depend on the kernel or the OS, probed for a queue depth before
/// any row runs. A probe builds a ring and drops it; it never opens a target. None means the engine can be built.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineCaps {
    /// Windows: why IoRing cannot be built at this queue depth.
    pub ioring: Option<String>,
    /// Linux: why an IOPOLL ring cannot be built.
    pub iopoll: Option<String>,
    /// Linux: why an SQPOLL ring cannot be built.
    pub sqpoll: Option<String>,
    /// Linux: why a native AIO context (io_setup) cannot be built at this queue depth.
    pub libaio: Option<String>,
}

/// The name a result and a refusal use for an engine kind.
pub fn engine_name(e: Engine) -> &'static str {
    match e {
        Engine::Native => "native",
        Engine::Ioring => "ioring",
        Engine::Passthrough => "passthrough",
        Engine::Libaio => "libaio",
        Engine::Preadv2 => "preadv2",
    }
}

/// linux/fs.h RWF_HIPRI, RWF_DSYNC and RWF_NOWAIT (the kernel's values; libc exports them, not the preadv2 wrapper).
pub const RWF_HIPRI: i32 = 0x1;
pub const RWF_DSYNC: i32 = 0x2;
pub const RWF_NOWAIT: i32 = 0x8;

/// The flags a row's preadv2/pwritev2 calls carry, or None when the row does not use preadv2.
pub fn rwf_flags(t: &Tuning) -> Option<i32> {
    if t.engine != Engine::Preadv2 {
        return None;
    }
    Some((if t.rwf_hipri { RWF_HIPRI } else { 0 }) | (if t.rwf_dsync { RWF_DSYNC } else { 0 }) | (if t.rwf_nowait { RWF_NOWAIT } else { 0 }))
}

/// Why a row's engine kind cannot run on this system, given what the probe found. A blocking QD1 row builds no ring, so
/// it is never refused for a ring it does not use.
pub fn engine_refusal(t: &Tuning, qd: u32, sync: bool, os: IoOs, caps: &EngineCaps) -> Option<String> {
    let _ = qd;
    if sync {
        return None;
    }
    if t.engine == Engine::Ioring && os == IoOs::Windows {
        if let Some(why) = &caps.ioring {
            return Some(format!("Engine = IoRing cannot be built on this system: {why}. Use the native engine."));
        }
    }
    if t.engine == Engine::Libaio && os == IoOs::Linux {
        if let Some(why) = &caps.libaio {
            return Some(format!("Engine = libaio cannot be built on this system: {why}. Use the native engine."));
        }
    }
    match (t.poll, os) {
        (PollMode::Iopoll, IoOs::Linux) => caps.iopoll.as_ref().map(|why| format!("Poll = iopoll cannot be built on this system: {why}. Turn polling off or use spin where allowed.")),
        (PollMode::Sqpoll, IoOs::Linux) => caps.sqpoll.as_ref().map(|why| format!("Poll = sqpoll cannot be built on this system: {why}. Turn polling off.")),
        _ => None,
    }
}

/// The completion batch a worker uses: (minimum completions per wait, most completions per wait). The minimum is
/// clamped to the requests in flight, so a wait can always be satisfied; the default maximum is the old 64.
pub fn effective_reap(t: &Tuning, inflight: u32) -> (u32, u32) {
    let max = if t.reap_max == 0 { DEFAULT_REAP_MAX } else { t.reap_max };
    let min = t.reap_min.max(1).min(inflight.max(1)).min(max);
    (min, max)
}

/// The engine name a result records: the base engine, then one "+" part for each io knob that is on. With every knob at
/// its default the name is the base engine's, as it always was.
pub fn io_variant_label(base: &str, t: &Tuning) -> String {
    let mut s = base.to_string();
    if t.registered {
        s.push_str("+registered");
    }
    match t.poll {
        PollMode::None => {}
        PollMode::Spin => s.push_str("+spin"),
        PollMode::Iopoll => s.push_str("+iopoll"),
        PollMode::Sqpoll => s.push_str("+sqpoll"),
    }
    if t.submit_batch > 0 {
        s.push_str(&format!("+submit{}", t.submit_batch));
    }
    if t.reap_min > 0 || t.reap_max > 0 {
        let max = if t.reap_max == 0 { DEFAULT_REAP_MAX } else { t.reap_max };
        s.push_str(&format!("+reap{}-{max}", t.reap_min.max(1)));
    }
    if t.rwf_hipri {
        s.push_str("+hipri");
    }
    if t.rwf_dsync {
        s.push_str("+dsync");
    }
    if t.rwf_nowait {
        s.push_str("+nowait");
    }
    s
}

/// What the running Windows reports about IoRing: the entry points found, the queue limits, and the completion event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoRingProbe {
    pub symbols: bool,
    pub max_sq: u32,
    pub max_cq: u32,
    pub completion_event: bool,
}

/// Whether IoRing can run a queue `qd` requests deep: the entry points must exist (an older Windows refuses here),
/// the ring must post completion events (the wait uses them), and the queue must fit the limits the system reports.
pub fn ioring_refusal(p: &IoRingProbe, qd: u32) -> Option<String> {
    if !p.symbols {
        return Some("Engine = IoRing needs Windows 11 (build 22000 or later): this Windows does not export the IoRing functions. Use the native engine.".into());
    }
    if !p.completion_event {
        return Some("Engine = IoRing needs completion events, which this IoRing does not post: the wait could not block. Use the native engine.".into());
    }
    let sq = (qd.max(1) + 1).next_power_of_two();
    if sq > p.max_sq {
        return Some(format!("Queue depth {qd} needs a submission queue of {sq}, above this IoRing's limit of {}. Lower the queue depth or use the native engine.", p.max_sq));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(symbols: bool, max_sq: u32, event: bool) -> IoRingProbe {
        IoRingProbe { symbols, max_sq, max_cq: 8192, completion_event: event }
    }

    #[test]
    fn ioring_is_refused_with_a_reason_where_it_cannot_run() {
        assert!(ioring_refusal(&probe(false, 4096, true), 8).unwrap().contains("Windows 11"));
        assert!(ioring_refusal(&probe(true, 4096, false), 8).unwrap().contains("completion events"));
        assert!(ioring_refusal(&probe(true, 16, true), 64).unwrap().contains("limit"));
        assert_eq!(ioring_refusal(&probe(true, 4096, true), 64), None);
    }

    fn t(f: impl FnOnce(&mut Tuning)) -> Tuning {
        let mut x = Tuning::default();
        f(&mut x);
        x
    }

    #[test]
    fn defaults_keep_the_engine_as_it_was() {
        let d = Tuning::default();
        assert_eq!(d.engine, Engine::Native);
        assert_eq!(d.poll, PollMode::None);
        assert!(!d.registered);
        assert_eq!((d.submit_batch, d.reap_min, d.reap_max), (0, 0, 0));
        for os in [IoOs::Windows, IoOs::Linux] {
            assert_eq!(io_knobs_refusal(&d, 8, false, true, os), None);
        }
    }

    #[test]
    fn ioring_is_refused_on_linux_where_io_uring_is_the_engine() {
        let r = t(|t| t.engine = Engine::Ioring);
        assert!(io_knobs_refusal(&r, 8, false, true, IoOs::Linux).unwrap().contains("IoRing"));
        assert_eq!(io_knobs_refusal(&r, 8, false, true, IoOs::Windows), None);
    }

    #[test]
    fn ioring_is_refused_on_the_blocking_path_instead_of_falling_back_to_sync() {
        let r = t(|t| t.engine = Engine::Ioring);
        let why = io_knobs_refusal(&r, 1, true, true, IoOs::Windows).expect("sync path has no ring");
        assert!(why.contains("queue depth"), "the reason tells the user what to change: {why}");
        assert_eq!(io_knobs_refusal(&r, 2, false, true, IoOs::Windows), None, "a real ring at QD2 is allowed");
    }

    #[test]
    fn a_probed_engine_that_cannot_be_built_refuses_its_row_before_any_io() {
        let no = EngineCaps::default();
        let gone = EngineCaps { ioring: Some("this Windows has no IoRing".into()), iopoll: Some("no polled ring".into()), sqpoll: Some("no kernel submit thread".into()), libaio: None };
        let ir = t(|t| t.engine = Engine::Ioring);
        assert_eq!(engine_refusal(&ir, 8, false, IoOs::Windows, &no), None);
        let why = engine_refusal(&ir, 8, false, IoOs::Windows, &gone).expect("IoRing cannot be built here");
        assert!(why.contains("no IoRing"), "the probe's reason reaches the user: {why}");
        let sq = t(|t| t.poll = PollMode::Sqpoll);
        assert!(engine_refusal(&sq, 8, false, IoOs::Linux, &gone).unwrap().contains("submit thread"));
        let io = t(|t| t.poll = PollMode::Iopoll);
        assert!(engine_refusal(&io, 8, false, IoOs::Linux, &gone).unwrap().contains("polled"));
        assert_eq!(engine_refusal(&sq, 8, false, IoOs::Linux, &no), None);
        assert_eq!(engine_refusal(&ir, 1, true, IoOs::Windows, &gone), None, "the blocking path builds no ring");
    }

    #[test]
    fn registered_needs_an_engine_with_registration() {
        let r = t(|t| t.registered = true);
        assert!(io_knobs_refusal(&r, 8, false, true, IoOs::Windows).unwrap().contains("IoRing"));
        let ok = t(|t| {
            t.registered = true;
            t.engine = Engine::Ioring;
        });
        assert_eq!(io_knobs_refusal(&ok, 8, false, true, IoOs::Windows), None);
        assert_eq!(io_knobs_refusal(&r, 8, false, true, IoOs::Linux), None);
        assert!(io_knobs_refusal(&r, 8, true, true, IoOs::Linux).is_some(), "sync path has no ring");
    }

    #[test]
    fn iopoll_and_sqpoll_are_linux_only_and_need_direct_io() {
        for p in [PollMode::Iopoll, PollMode::Sqpoll] {
            let r = t(|t| t.poll = p);
            assert!(io_knobs_refusal(&r, 8, false, true, IoOs::Windows).unwrap().contains("Linux"));
            assert_eq!(io_knobs_refusal(&r, 8, false, true, IoOs::Linux), None);
            assert!(io_knobs_refusal(&r, 8, false, false, IoOs::Linux).unwrap().contains("unbuffered"));
        }
    }

    #[test]
    fn spin_polls_on_both_systems_but_not_on_the_blocking_path() {
        let s = t(|t| t.poll = PollMode::Spin);
        assert_eq!(io_knobs_refusal(&s, 8, false, true, IoOs::Windows), None);
        assert_eq!(io_knobs_refusal(&s, 8, false, true, IoOs::Linux), None);
        assert!(io_knobs_refusal(&s, 1, true, true, IoOs::Linux).is_some());
    }

    #[test]
    fn batch_and_reap_knobs_must_be_able_to_fill() {
        assert!(io_knobs_refusal(&t(|t| t.submit_batch = 9), 8, false, true, IoOs::Linux).unwrap().contains("queue depth"));
        assert_eq!(io_knobs_refusal(&t(|t| t.submit_batch = 8), 8, false, true, IoOs::Linux), None);
        assert!(io_knobs_refusal(&t(|t| { t.reap_min = 4; t.reap_max = 2 }), 8, false, true, IoOs::Windows).unwrap().contains("reap"));
        assert_eq!(io_knobs_refusal(&t(|t| t.reap_max = 4097), 8, false, true, IoOs::Windows), None, "no reap ceiling: 4097 is taken as set");
        assert_eq!(io_knobs_refusal(&t(|t| t.reap_max = u32::MAX), 8, false, true, IoOs::Windows), None, "the field width is the only limit");
        assert!(io_knobs_refusal(&t(|t| t.reap_min = 9), 8, false, true, IoOs::Windows).unwrap().contains("reap"));
        assert!(io_knobs_refusal(&t(|t| t.submit_batch = 2), 1, true, true, IoOs::Linux).is_some(), "sync path has no batches");
    }

    #[test]
    fn the_engine_name_records_each_io_knob_that_is_on() {
        assert_eq!(io_variant_label("io_uring", &Tuning::default()), "io_uring", "defaults keep the base name");
        let on = t(|t| {
            t.registered = true;
            t.poll = PollMode::Sqpoll;
            t.submit_batch = 4;
            t.reap_max = 32;
        });
        assert_eq!(io_variant_label("io_uring", &on), "io_uring+registered+sqpoll+submit4+reap1-32");
        assert_eq!(io_variant_label("ioring", &t(|t| t.registered = true)), "ioring+registered");
    }

    #[test]
    fn lookaside_loop_refuses_the_batch_knobs() {
        let la = t(|t| {
            t.loop_mode = LoopMode::Lookaside;
            t.submit_batch = 2;
        });
        assert!(io_knobs_refusal(&la, 8, false, true, IoOs::Linux).unwrap().contains("lookaside"));
        let plain = t(|t| t.loop_mode = LoopMode::Lookaside);
        assert_eq!(io_knobs_refusal(&plain, 8, false, true, IoOs::Linux), None);
    }

    #[test]
    fn effective_reap_values_are_clamped_to_current_inflight() {
        assert_eq!(effective_reap(&Tuning::default(), 8), (1, 64));
        assert_eq!(effective_reap(&t(|t| { t.reap_min = 3; t.reap_max = 10 }), 8), (3, 10));
        assert_eq!(effective_reap(&t(|t| { t.reap_min = 5; t.reap_max = 10 }), 2), (2, 10));
        assert_eq!(effective_reap(&t(|t| t.reap_max = 300), 300), (1, 300));
        assert_eq!(effective_reap(&t(|t| t.reap_max = 5000), 8), (1, 5000), "a reap max above 4096 is taken as set");
    }

    #[test]
    fn the_linux_queue_engines_are_refused_on_windows_with_a_reason() {
        for e in [Engine::Libaio, Engine::Preadv2] {
            let r = t(|t| t.engine = e);
            let why = io_knobs_refusal(&r, 1, true, true, IoOs::Windows).expect("Linux only");
            assert!(why.contains("Linux only"), "{e:?}: {why}");
            assert_eq!(io_knobs_refusal(&r, 1, true, true, IoOs::Linux).is_some(), e == Engine::Libaio, "{e:?} on Linux");
        }
    }

    #[test]
    fn libaio_needs_a_queue_and_direct_io() {
        let la = t(|t| t.engine = Engine::Libaio);
        assert_eq!(io_knobs_refusal(&la, 8, false, true, IoOs::Linux), None);
        assert!(io_knobs_refusal(&la, 1, true, true, IoOs::Linux).unwrap().contains("queue"), "the blocking QD1 path has no queue");
        let buffered = io_knobs_refusal(&la, 8, false, false, IoOs::Linux).expect("buffered libaio refused");
        assert!(buffered.contains("O_DIRECT") && buffered.contains("unbuffered"), "{buffered}");
    }

    #[test]
    fn libaio_refuses_the_io_uring_only_knobs() {
        let la = |f: fn(&mut Tuning)| t(|x| { x.engine = Engine::Libaio; f(x) });
        assert!(io_knobs_refusal(&la(|x| x.registered = true), 8, false, true, IoOs::Linux).unwrap().contains("io_uring"));
        assert!(io_knobs_refusal(&la(|x| x.poll = PollMode::Iopoll), 8, false, true, IoOs::Linux).unwrap().contains("io_uring"));
        assert!(io_knobs_refusal(&la(|x| x.poll = PollMode::Sqpoll), 8, false, true, IoOs::Linux).unwrap().contains("io_uring"));
        assert_eq!(io_knobs_refusal(&la(|x| x.poll = PollMode::Spin), 8, false, true, IoOs::Linux), None, "spin is a loop, not a kernel setup");
    }

    #[test]
    fn preadv2_is_the_blocking_path_only() {
        let p = t(|t| t.engine = Engine::Preadv2);
        assert_eq!(io_knobs_refusal(&p, 1, true, false, IoOs::Linux), None, "buffered is fine on the blocking path");
        let deep = io_knobs_refusal(&p, 8, false, true, IoOs::Linux).expect("one request at a time");
        assert!(deep.contains("queue depth 1"), "{deep}");
    }

    #[test]
    fn rwf_flags_need_preadv2_and_nowait_needs_unbuffered() {
        let native = t(|t| t.rwf_hipri = true);
        assert!(io_knobs_refusal(&native, 8, false, true, IoOs::Linux).unwrap().contains("preadv2"));
        let nw = t(|t| {
            t.engine = Engine::Preadv2;
            t.rwf_nowait = true;
        });
        assert!(io_knobs_refusal(&nw, 1, true, false, IoOs::Linux).unwrap().contains("unbuffered"), "EAGAIN on buffered I/O");
        assert_eq!(io_knobs_refusal(&nw, 1, true, true, IoOs::Linux), None);
    }

    #[test]
    fn rwf_bits_are_the_kernel_flag_values() {
        assert_eq!(rwf_flags(&Tuning::default()), None, "only preadv2 takes flags");
        let p = |f: fn(&mut Tuning)| rwf_flags(&t(|x| { x.engine = Engine::Preadv2; f(x) }));
        assert_eq!(p(|_| {}), Some(0));
        assert_eq!(p(|x| x.rwf_hipri = true), Some(0x1), "RWF_HIPRI, linux/fs.h");
        assert_eq!(p(|x| x.rwf_dsync = true), Some(0x2), "RWF_DSYNC");
        assert_eq!(p(|x| x.rwf_nowait = true), Some(0x8), "RWF_NOWAIT");
        assert_eq!(p(|x| { x.rwf_hipri = true; x.rwf_dsync = true; x.rwf_nowait = true }), Some(0xb));
    }

    #[test]
    fn a_libaio_context_that_cannot_be_made_refuses_its_row_with_the_probe_reason() {
        let la = t(|t| t.engine = Engine::Libaio);
        let gone = EngineCaps { libaio: Some("io_setup returned EAGAIN".into()), ..EngineCaps::default() };
        assert_eq!(engine_refusal(&la, 8, false, IoOs::Linux, &EngineCaps::default()), None);
        let why = engine_refusal(&la, 8, false, IoOs::Linux, &gone).expect("libaio cannot be built");
        assert!(why.contains("io_setup returned EAGAIN"), "{why}");
        assert_eq!(engine_refusal(&la, 1, true, IoOs::Linux, &gone), None, "the blocking path builds no context");
    }

    #[test]
    fn the_engine_name_records_the_rwf_flags_that_are_on() {
        let on = t(|t| {
            t.engine = Engine::Preadv2;
            t.rwf_hipri = true;
            t.rwf_dsync = true;
            t.rwf_nowait = true;
        });
        assert_eq!(io_variant_label("preadv2", &on), "preadv2+hipri+dsync+nowait");
        assert_eq!(io_variant_label("preadv2", &t(|t| t.engine = Engine::Preadv2)), "preadv2", "defaults keep the base name");
    }
}

//! NVMe Sanitize (block or crypto erase): the decision logic both systems share, with no device code.
//!
//! Windows: the command goes out as SCSI SANITIZE (48h, service action 02h block or 03h crypto, IMMED 0) through
//! IOCTL_SCSI_PASS_THROUGH. StorNVMe translates it to NVMe Sanitize (admin 84h) and holds the call until the drive raises its
//! sanitize-completed event, so the call can block for the whole erase. Linux: NVMe Sanitize goes out as it is, through
//! NVME_IOCTL_ADMIN_CMD, and the call returns as soon as the drive has started. On both, the call's result alone proves nothing:
//! the end is judged by the Sanitize Status log (81h).
//!
//! `monitor` is fed by a `Source` (two threads on Windows, `Poll` on Linux, a script in the tests) and never touches a device.

use super::SanitizeReading;
use serde::{Deserialize, Serialize};

/// What the Sanitize does. Overwrite has no SCSI translation in StorNVMe, so it is not offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SanitizeAction {
    Block,
    Crypto,
}

impl SanitizeAction {
    /// NVMe SANACT (CDW10 bits 2:0): 2 block erase, 4 crypto erase. The Sanitize Status log repeats it in SCDW10.
    pub fn sanact(self) -> u32 {
        match self {
            SanitizeAction::Block => 2,
            SanitizeAction::Crypto => 4,
        }
    }
    /// SANICAP bit: 0 crypto erase, 1 block erase.
    pub fn sanicap_bit(self) -> u32 {
        match self {
            SanitizeAction::Block => 0x2,
            SanitizeAction::Crypto => 0x1,
        }
    }
    /// The plain name shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            SanitizeAction::Block => "Sanitize (block)",
            SanitizeAction::Crypto => "Sanitize (crypto)",
        }
    }
    /// The command's own name, for technical details.
    pub fn command(self) -> &'static str {
        match self {
            SanitizeAction::Block => "NVMe Sanitize, block erase (SANACT 2)",
            SanitizeAction::Crypto => "NVMe Sanitize, crypto erase (SANACT 4)",
        }
    }
    /// The drive's own time estimate for this action, when it reports one.
    pub fn estimate(self, r: &SanitizeReading) -> Option<u32> {
        match self {
            SanitizeAction::Block => r.est_block_secs,
            SanitizeAction::Crypto => r.est_crypto_secs,
        }
        .filter(|s| *s > 0)
    }
    /// How this system sends the command, for technical details.
    pub fn sent_as() -> &'static str {
        if cfg!(windows) { "sent as SCSI SANITIZE" } else { "sent as an NVMe admin command" }
    }
    /// The 10-byte SCSI SANITIZE CDB with IMMED, ZNR and AUSE clear (StorNVMe accepts IMMED 0 only).
    pub fn cdb(self) -> [u8; 10] {
        let mut c = [0u8; 10];
        c[0] = 0x48;
        c[1] = match self {
            SanitizeAction::Block => 0x02,
            SanitizeAction::Crypto => 0x03,
        };
        c
    }
}

/// The whole wait: 3x the drive's estimate plus 10 minutes, at most 48 h; 24 h without an estimate.
pub fn time_limit_secs(action: SanitizeAction, r: &SanitizeReading) -> u64 {
    action.estimate(r).map_or(24 * 3600, |e| (u64::from(e) * 3 + 600).min(48 * 3600))
}

/// The timeout of the blocking call: the whole wait, at least 30 minutes (classpnp's own block-erase default) and at most 30 h.
/// When it passes, Windows may reset the controller; the drive goes on by itself.
pub fn send_timeout_secs(limit: u64) -> u32 {
    limit.clamp(1800, 108_000) as u32
}

/// How long the drive's progress may stand still before the Sanitize counts as stuck: twice the drive's estimate, at least
/// 5 minutes; 15 minutes when the drive gives no estimate. Some drives report nothing between the start and the end, so the
/// estimate has to fit inside.
pub fn stall_limit_secs(action: SanitizeAction, r: &SanitizeReading) -> u64 {
    action.estimate(r).map_or(900, |e| (u64::from(e) * 2).max(300))
}

/// From here on the text says that the progress is standing still.
pub const SAY_UNMOVED_AFTER_S: f64 = 60.0;
/// How long the log may lag behind a call that returned success before the outcome is unknown.
pub const LOG_LAG_S: f64 = 30.0;
/// How long a refused command is watched before "nothing changed" is accepted.
pub const REFUSED_WATCH_S: f64 = 5.0;
/// How long a call that failed without a clear refusal is watched for a Sanitize that started anyway.
pub const UNCLEAR_WATCH_S: f64 = 600.0;
/// How long the log may stay unreadable once the call has returned.
pub const LOG_LOST_S: f64 = 60.0;
/// How long the call may stay pending after the log shows the end. A pending call can still reset the controller when it times
/// out, so no benchmark starts under one.
pub const CALL_RETURN_S: f64 = 60.0;

/// What becomes of the disk after an erase that is not proven.
const HELD_TAIL: &str = if cfg!(windows) { "The disk stays offline until Verify and bring online passes." } else { "MapIO keeps the disk held until Verify passes." };

/// The system that carries the command, as named in the texts.
const OS: &str = if cfg!(windows) { "Windows" } else { "Linux" };

/// What the call that sent the command returned.
#[derive(Clone, Debug, PartialEq)]
pub struct SendResult {
    /// The call and the command both report success.
    pub ok: bool,
    /// A clear refusal: the driver or the drive says it did not take the command.
    pub refused: bool,
    pub text: String,
}

impl SendResult {
    /// From a SCSI pass-through call: `error` is the failed call's own error; sense is (key, ASC, ASCQ).
    pub fn scsi(error: Option<String>, status: u8, sense: Option<(u8, u8, u8)>) -> Self {
        match error {
            Some(e) => SendResult { ok: false, refused: false, text: format!("SCSI SANITIZE: the call failed ({e})") },
            None => {
                let detail = sense.map_or(String::new(), |(k, a, q)| format!(", sense {k:x}/{a:02x}/{q:02x}"));
                // CHECK CONDITION with ILLEGAL REQUEST: the command was not taken.
                SendResult { ok: status == 0, refused: status == 2 && sense.is_some_and(|s| s.0 == 5), text: format!("SCSI SANITIZE: SCSI status {status:02x}h{detail}") }
            }
        }
    }
    /// From an NVMe admin call: `status` is the drive's completion status when there is one, else `error` is the call's own.
    pub fn nvme(status: Option<u32>, error: &str) -> Self {
        match status {
            Some(0) => SendResult { ok: true, refused: false, text: "NVMe Sanitize: status 0h".into() },
            Some(s) => {
                // Status code type and code (bits 10:0), without the retry and more bits. Invalid opcode, invalid field, operation
                // denied, and Sanitize prohibited while the persistent memory region is enabled: the drive did not start one.
                // Every other status (an abort or a host path error among them) leaves it open.
                SendResult { ok: false, refused: matches!(s & 0x7ff, 0x001 | 0x002 | 0x015 | 0x123), text: format!("NVMe Sanitize: status {s:x}h") }
            }
            None => SendResult { ok: false, refused: false, text: format!("NVMe Sanitize: the call failed ({error})") },
        }
    }
}

/// Decodes the sense buffer: fixed format (70h/71h) or descriptor format (72h/73h).
pub fn decode_sense(s: &[u8]) -> Option<(u8, u8, u8)> {
    match s.first()? & 0x7f {
        0x70 | 0x71 if s.len() >= 14 => Some((s[2] & 0x0f, s[12], s[13])),
        0x72 | 0x73 if s.len() >= 4 => Some((s[1] & 0x0f, s[2], s[3])),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    /// One reading of log 81h; None when it could not be read.
    Log(Option<SanitizeReading>),
    /// The blocking call returned.
    Sent(SendResult),
}

/// Where the readings and the call's result come from.
pub trait Source {
    /// The next message, waiting at most about a second. None: nothing arrived.
    fn next(&mut self) -> Option<Msg>;
    /// Seconds since the command was sent.
    fn elapsed(&self) -> f64;
}

/// How a Sanitize that was sent ended.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    /// The log shows this Sanitize completed and the call has returned.
    Completed(SanitizeReading),
    /// The command was refused and the log shows that nothing changed.
    Refused(String),
    /// Everything else: the command may have reached the drive. The text says what is known.
    Failed(String),
}

/// What the user sees while it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub elapsed_s: f64,
    /// The drive's own progress, percent; None while the log cannot be read or shows no running Sanitize.
    pub percent: Option<f64>,
    /// Seconds since the drive's progress last moved.
    pub unmoved_s: f64,
}

/// The drive's own estimate and limits, from the reading before the command.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub total_s: u64,
    pub stall_s: u64,
}

impl Limits {
    pub fn of(action: SanitizeAction, before: &SanitizeReading) -> Self {
        Limits { total_s: time_limit_secs(action, before), stall_s: stall_limit_secs(action, before) }
    }
}

pub fn progress_text(action: SanitizeAction, p: &Progress, l: &Limits) -> String {
    let head = format!("{}: {:.0} s", action.label(), p.elapsed_s);
    let at = p.percent.map_or("the drive reports no progress yet".to_string(), |v| format!("the drive reports {v:.0}%"));
    if p.unmoved_s < SAY_UNMOVED_AFTER_S {
        return format!("{head}, {at}");
    }
    format!("{head}, {at} and has not moved for {:.0} s. If it stands still for {} s, MapIO calls it stuck and no benchmark starts", p.unmoved_s, l.stall_s)
}

/// SCDW10 bits that tell one kind of Sanitize from another: SANACT (2:0) and No-Deallocate After Sanitize (9), which MapIO never sets.
const KIND_BITS: u32 = 0x207;

fn is_kind(scdw10: u32, action: SanitizeAction) -> bool {
    scdw10 & KIND_BITS == action.sanact()
}

/// Whether the log now tells of a Sanitize the reading before the command did not.
fn is_new(armed: &SanitizeReading, r: &SanitizeReading) -> bool {
    r.sos == 2 || r.sos != armed.sos || r.scdw10 != armed.scdw10 || (r.gde && !armed.gde)
}

/// Whether a fast Sanitize could leave the log exactly as it is now: the last one was the same action, it completed, and nothing
/// was written since (Global Data Erased is set). A block has to be written first, or the end could not be told from the start.
pub fn needs_arming(before: &SanitizeReading, action: SanitizeAction) -> bool {
    before.sos == 1 && before.gde && is_kind(before.scdw10, action)
}

/// What a Sanitize is told apart by later: the action, and the log right before the command. Kept in the offline marker, so the
/// check after a failed run or a restart does not take an older Sanitize for this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Armed {
    pub action: SanitizeAction,
    pub before: SanitizeReading,
}

impl Armed {
    /// From the reading at planning time. When a block is written first, the drive clears Global Data Erased.
    pub fn planned(action: SanitizeAction, now: SanitizeReading) -> Self {
        let gde = now.gde && !needs_arming(&now, action);
        Armed { action, before: SanitizeReading { gde, ..now } }
    }
}

/// Whether a disk left after a Sanitize may go online, from the log now. Ok(None): that Sanitize completed. Ok(Some(text)): the disk
/// is safe to use but the erase is not proven, and the text says so.
pub fn after_hold(armed: Option<&Armed>, now: Option<&SanitizeReading>) -> Result<Option<String>, String> {
    let r = now.ok_or("the Sanitize Status log (81h) could not be read")?;
    match r.sos {
        2 => return Err(format!("the drive reports the Sanitize still running, status 2, at {:.0}%", percent(r))),
        3 => return Err("the drive reports that the Sanitize failed, status 3".into()),
        0 | 1 | 4 => {}
        s => return Err(format!("the Sanitize Status log (81h) shows the unknown status {s}")),
    }
    let Some(a) = armed else {
        return if r.sos == 0 {
            Err("the Sanitize Status log (81h) shows status 0: no Sanitize has completed on this drive".into())
        } else {
            // Refusing here would leave the disk offline for good: no new erase starts on a disk with an open marker.
            Ok(Some("NOT PROVEN: MapIO has no log reading from before its command, so this erase cannot be shown to have run. The old data may still be on the drive.".into()))
        };
    };
    if !is_new(&a.before, r) {
        return Ok(Some("NOT PROVEN: the drive's own log shows no new Sanitize since before the command, so the erase most likely did not run. The old data may still be on the drive.".into()));
    }
    // Status 4 belongs to a Sanitize sent with No-Deallocate, so it is never MapIO's.
    if r.sos == 4 || !is_kind(r.scdw10, a.action) {
        return Ok(Some("NOT PROVEN: the drive's last Sanitize is not the one MapIO sent. The old data may still be on the drive.".into()));
    }
    Ok(None)
}

/// Follows a sent Sanitize to its end. `armed` is the log reading right before the command.
pub fn monitor(src: &mut dyn Source, action: SanitizeAction, armed: &SanitizeReading, limits: Limits, say: &mut dyn FnMut(&Progress)) -> End {
    let mut sent: Option<(SendResult, f64)> = None;
    let mut last: Option<SanitizeReading> = None;
    let mut last_ok = 0.0f64;
    let mut moved_at = 0.0f64;
    let mut running = false; // this Sanitize was seen in progress
    let mut finished: Option<(SanitizeReading, f64)> = None;
    let mut fresh = 0u32; // readings that arrived after the call returned
    let stuck_tail = format!("No benchmark starts on it. Leave the drive powered and check it again later. If it still does not move, look for a firmware update from the drive's maker. {HELD_TAIL}");
    loop {
        let msg = src.next();
        let now = src.elapsed();
        match msg {
            Some(Msg::Sent(r)) => {
                sent = Some((r, now));
                fresh = 0;
            }
            Some(Msg::Log(Some(r))) => {
                last_ok = now;
                fresh += 1;
                if last.as_ref().is_none_or(|p| p.sos != r.sos || p.sprog != r.sprog) {
                    moved_at = now;
                }
                running |= r.sos == 2;
                if r.sos != 2 && finished.is_none() && (running || is_new(armed, &r)) {
                    finished = Some((r, now));
                }
                last = Some(r);
            }
            Some(Msg::Log(None)) | None => {}
        }
        if let Some((r, at)) = finished {
            let mine = r.sos == 1 && is_kind(r.scdw10, action);
            match r.sos {
                3 => return End::Failed("The drive reports that the Sanitize failed (status 3). Data may be partly erased and the drive may refuse reads and writes until a new Sanitize completes.".into()),
                1 if mine => {}
                1 | 4 => return End::Failed(format!("The Sanitize Status log shows a completed Sanitize of another kind (SCDW10 {:08x}h), so the outcome of this one is unknown.", r.scdw10)),
                s => return End::Failed(format!("The Sanitize Status log went to status {s} without a completed Sanitize; the outcome is unknown.")),
            }
            match &sent {
                Some(_) => return End::Completed(r),
                None if now - at >= CALL_RETURN_S => return End::Failed(format!("The drive reports the Sanitize completed, but {OS} has not returned the call after {CALL_RETURN_S:.0} s. A pending call can still reset the drive, so no benchmark starts. Restart {OS} before you use the drive.")),
                None => continue,
            }
        }
        let unmoved = now - moved_at;
        if let Some((r, at)) = &sent {
            let since = now - at;
            if !running {
                let unchanged = last.as_ref().is_some_and(|l| !is_new(armed, l));
                if r.refused && since >= REFUSED_WATCH_S && unchanged && fresh >= 2 {
                    return End::Refused(format!("Refused: {OS} or the drive did not take the erase command ({}). The Sanitize Status log is unchanged, so no Sanitize started.", r.text));
                }
                if r.ok && since >= LOG_LAG_S {
                    return End::Failed("The call returned success, but the Sanitize Status log does not show this Sanitize. A success code alone is not proof, so the outcome is unknown.".into());
                }
                if !r.ok && since >= UNCLEAR_WATCH_S {
                    return End::Failed(format!("{}, and the Sanitize Status log shows no Sanitize after {UNCLEAR_WATCH_S:.0} s; the outcome is unknown.", r.text));
                }
            }
            if now - last_ok.max(*at) >= LOG_LOST_S {
                return End::Failed(format!("The Sanitize Status log has not answered for {LOG_LOST_S:.0} s after the call returned; the drive's state is unknown."));
            }
        }
        // A pending call or a running Sanitize whose progress stands still. After a call that returned without one running, the
        // checks above decide.
        if (running || sent.is_none()) && unmoved >= limits.stall_s as f64 {
            let at = match (&last, running) {
                (Some(r), true) => format!("The erase is stuck: the drive's progress has stood at {:.0}% for {unmoved:.0} s.", percent(r)),
                (Some(_), false) => format!("The erase is stuck: {unmoved:.0} s after the command the drive does not report a running Sanitize and {OS} has not returned the call."),
                (None, _) => format!("The erase is stuck: the call has not returned and the drive's progress could not be read for {unmoved:.0} s."),
            };
            return End::Failed(format!("{at} {stuck_tail}"));
        }
        if now >= limits.total_s as f64 {
            return End::Failed(format!("The Sanitize is still running after {} s, the longest MapIO waits for this drive. {stuck_tail}", limits.total_s));
        }
        say(&Progress { elapsed_s: now, percent: last.as_ref().filter(|r| r.sos == 2).map(percent), unmoved_s: unmoved });
    }
}

/// SPROG as percent (n of 65536).
pub fn percent(r: &SanitizeReading) -> f64 {
    f64::from(r.sprog) / 655.36
}

/// Seconds between two readings once the call has returned: the end is decided on the next few.
pub const AFTER_CALL_GAP_S: f64 = 2.0;

/// Seconds until the next log reading: close together at the start, then sparse, because polling can slow the Sanitize (NVMe
/// Base 2.4, 8.1.27).
pub fn poll_gap_secs(elapsed_s: f64) -> f64 {
    match elapsed_s {
        t if t < 20.0 => 1.0,
        t if t < 120.0 => 5.0,
        _ => 30.0,
    }
}

/// Time as the waits see it; the tests run it by hand.
pub trait Clock {
    fn now(&self) -> f64;
    fn sleep(&mut self, seconds: f64);
}

/// The real clock, from the moment it is made.
pub struct Wall(std::time::Instant);
impl Default for Wall {
    fn default() -> Self {
        Wall(std::time::Instant::now())
    }
}
impl Clock for Wall {
    fn now(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
    fn sleep(&mut self, seconds: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
    }
}

/// A `Source` for a call that returns at once: its result first, then the log, read by `log` at the usual gaps.
pub struct Poll<'a> {
    sent: Option<SendResult>,
    log: Box<dyn FnMut() -> Option<SanitizeReading> + 'a>,
    clock: &'a mut dyn Clock,
    next_at: f64,
}

impl<'a> Poll<'a> {
    pub fn new(sent: SendResult, clock: &'a mut dyn Clock, log: impl FnMut() -> Option<SanitizeReading> + 'a) -> Self {
        let next_at = clock.now() + 1.0;
        Poll { sent: Some(sent), log: Box::new(log), clock, next_at }
    }
}

impl Source for Poll<'_> {
    fn next(&mut self) -> Option<Msg> {
        if let Some(r) = self.sent.take() {
            return Some(Msg::Sent(r));
        }
        let left = self.next_at - self.clock.now();
        if left > 0.0 {
            self.clock.sleep(left.min(1.0));
        }
        if self.clock.now() < self.next_at {
            return None;
        }
        let r = (self.log)();
        let now = self.clock.now();
        self.next_at = now + poll_gap_secs(now);
        Some(Msg::Log(r))
    }
    fn elapsed(&self) -> f64 {
        self.clock.now()
    }
}

/// Whether the stornvme setting ForceCryptoEraseToUseFormatNVM (entries like `VEN_8086&DEV_... value`) names this PCI vendor.
/// For a listed controller Windows sends a crypto SANITIZE as Format NVM, which log 81h can never confirm.
pub fn crypto_goes_out_as_format(entries: &[String], vid: u16) -> bool {
    let want = format!("VEN_{vid:04X}");
    entries.iter().any(|e| e.to_ascii_uppercase().contains(&want))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const IDLE: SanitizeReading = SanitizeReading { sprog: 0xffff, sos: 1, gde: false, scdw10: 2, est_block_secs: Some(30), est_crypto_secs: Some(10) };

    /// Messages at fixed seconds; the clock moves one second per empty wait.
    struct Script {
        now: f64,
        msgs: VecDeque<(f64, Msg)>,
        /// After the script: this reading every second.
        then: Option<SanitizeReading>,
    }
    impl Source for Script {
        fn next(&mut self) -> Option<Msg> {
            if let Some((t, _)) = self.msgs.front() {
                if *t <= self.now + 1.0 {
                    let (t, m) = self.msgs.pop_front().unwrap();
                    self.now = self.now.max(t);
                    return Some(m);
                }
            }
            self.now += 1.0;
            if self.msgs.is_empty() { self.then.map(|r| Msg::Log(Some(r))) } else { None }
        }
        fn elapsed(&self) -> f64 {
            self.now
        }
    }

    fn good() -> Msg {
        Msg::Sent(SendResult::scsi(None, 0, None))
    }
    fn log(sos: u8, sprog: u16, gde: bool, scdw10: u32) -> Msg {
        Msg::Log(Some(SanitizeReading { sos, sprog, gde, scdw10, ..IDLE }))
    }
    fn run(action: SanitizeAction, armed: SanitizeReading, msgs: Vec<(f64, Msg)>, then: Option<SanitizeReading>) -> (End, Vec<Progress>, f64) {
        let mut s = Script { now: 0.0, msgs: msgs.into(), then };
        let mut said = Vec::new();
        let end = monitor(&mut s, action, &armed, Limits::of(action, &armed), &mut |p| said.push(p.clone()));
        (end, said, s.now)
    }

    #[test]
    fn the_cdb_has_immed_clear_and_the_right_service_action() {
        assert_eq!(SanitizeAction::Block.cdb(), [0x48, 0x02, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(SanitizeAction::Crypto.cdb(), [0x48, 0x03, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_normal_block_erase_ends_when_the_log_says_so() {
        let (end, said, _) = run(SanitizeAction::Block, IDLE, vec![(1.0, log(2, 655, false, 2)), (4.0, log(2, 40000, false, 2)), (6.0, good()), (6.5, log(1, 0xffff, true, 2))], None);
        assert!(matches!(end, End::Completed(r) if r.gde), "{end:?}");
        assert!(said.iter().any(|p| p.percent.is_some_and(|v| v > 60.0)));
    }

    #[test]
    fn a_call_that_returns_early_is_not_the_end() {
        // The call can return while the drive still works: the end is the log's.
        let (end, _, t) = run(SanitizeAction::Crypto, IDLE, vec![(0.1, good()), (1.0, log(2, 655, false, 4)), (5.4, log(1, 0xffff, true, 4))], None);
        assert!(matches!(end, End::Completed(_)), "{end:?}");
        assert!(t >= 5.4);
    }

    #[test]
    fn a_success_code_with_an_unchanged_log_is_not_proof() {
        let (end, _, t) = run(SanitizeAction::Block, IDLE, vec![(1.0, good())], Some(IDLE));
        assert!(matches!(&end, End::Failed(m) if m.contains("not proof")), "{end:?}");
        assert!(t >= LOG_LAG_S);
    }

    #[test]
    fn progress_that_stands_still_is_said_and_then_stops_the_run() {
        let stuck = SanitizeReading { sos: 2, sprog: 655, gde: false, scdw10: 2, ..IDLE };
        let (end, said, t) = run(SanitizeAction::Block, IDLE, vec![], Some(stuck));
        assert!(matches!(&end, End::Failed(m) if m.contains("stuck") && m.contains("1%") && m.contains("No benchmark starts")), "{end:?}");
        assert!((300.0..=303.0).contains(&t), "the 5 minute floor applies to a 30 s estimate: {t}");
        let l = Limits::of(SanitizeAction::Block, &IDLE);
        assert!(!progress_text(SanitizeAction::Block, &said[10], &l).contains("not moved"));
        assert!(progress_text(SanitizeAction::Block, said.last().unwrap(), &l).contains("has not moved for"));
    }

    #[test]
    fn a_slow_drive_that_keeps_moving_is_not_stuck() {
        let armed = SanitizeReading { est_block_secs: Some(1200), ..IDLE };
        let mut m: Vec<(f64, Msg)> = (1..20u16).map(|k| (f64::from(k) * 100.0, log(2, k * 3000, false, 2))).collect();
        m.push((2000.0, good()));
        m.push((2001.0, log(1, 0xffff, true, 2)));
        assert!(matches!(run(SanitizeAction::Block, armed, m, None).0, End::Completed(_)));
    }

    #[test]
    fn a_drive_that_reports_only_start_and_end_gets_its_own_estimate() {
        let armed = SanitizeReading { est_block_secs: Some(371), ..IDLE };
        let (end, _, _) = run(SanitizeAction::Block, armed, vec![(1.0, log(2, 655, false, 2)), (380.0, good()), (381.0, log(1, 0xffff, true, 2))], None);
        assert!(matches!(end, End::Completed(_)), "{end:?}");
    }

    #[test]
    fn an_unreadable_log_while_the_call_is_pending_is_not_a_failure_but_never_passes_either() {
        let (end, _, _) = run(SanitizeAction::Block, IDLE, vec![(1.0, Msg::Log(None)), (90.0, good()), (91.0, log(1, 0xffff, true, 2))], None);
        assert!(matches!(end, End::Completed(_)), "{end:?}");
        let (end, _, _) = run(SanitizeAction::Block, IDLE, vec![(1.0, good())], None);
        assert!(matches!(&end, End::Failed(_)), "{end:?}");
        let (end, _, t) = run(SanitizeAction::Block, IDLE, vec![], None);
        assert!(matches!(&end, End::Failed(m) if m.contains("could not be read")), "{end:?}");
        assert!(t >= 300.0);
    }

    #[test]
    fn a_refusal_needs_an_unchanged_log() {
        let refused = || Msg::Sent(SendResult::scsi(None, 2, Some((5, 0x20, 0))));
        let (end, _, t) = run(SanitizeAction::Block, IDLE, vec![(0.1, refused())], Some(IDLE));
        assert!(matches!(&end, End::Refused(m) if m.starts_with("Refused:")), "{end:?}");
        assert!(t >= REFUSED_WATCH_S);
        let (end, _, _) = run(SanitizeAction::Block, IDLE, vec![(0.1, refused()), (1.0, log(2, 655, false, 2)), (9.0, log(1, 0xffff, true, 2))], None);
        assert!(matches!(end, End::Completed(_)), "the drive ran it anyway: {end:?}");
    }

    #[test]
    fn a_failed_call_is_followed_and_never_reported_as_refused() {
        let timeout = Msg::Sent(SendResult::scsi(Some("121".into()), 0, None));
        let (end, _, t) = run(SanitizeAction::Block, IDLE, vec![(1.0, timeout)], Some(IDLE));
        assert!(matches!(&end, End::Failed(m) if m.contains("unknown")), "{end:?}");
        assert!(t >= UNCLEAR_WATCH_S);
    }

    #[test]
    fn a_failed_sanitize_or_another_kind_is_an_error() {
        assert!(matches!(run(SanitizeAction::Block, IDLE, vec![(1.0, log(2, 1, false, 2)), (2.0, log(3, 1, false, 2))], None).0, End::Failed(m) if m.contains("failed")));
        assert!(matches!(run(SanitizeAction::Block, IDLE, vec![(1.0, good()), (2.0, log(1, 0xffff, true, 4))], None).0, End::Failed(m) if m.contains("another kind")));
        for (sos, scdw10) in [(4, 0x202), (4, 2), (1, 0x202)] {
            let end = run(SanitizeAction::Block, IDLE, vec![(1.0, good()), (2.0, log(sos, 0xffff, true, scdw10))], None).0;
            assert!(matches!(&end, End::Failed(m) if m.contains("another kind")), "{sos} {scdw10:x}: {end:?}");
        }
    }

    #[test]
    fn a_call_that_never_returns_blocks_the_benchmark_even_when_the_drive_is_done() {
        let (end, _, _) = run(SanitizeAction::Block, IDLE, vec![(1.0, log(2, 1, false, 2)), (2.0, log(1, 0xffff, true, 2))], None);
        assert!(matches!(&end, End::Failed(m) if m.contains("Restart ")), "{end:?}");
    }

    #[test]
    fn a_second_erase_of_a_blank_drive_has_to_be_armed() {
        assert!(needs_arming(&SanitizeReading { gde: true, ..IDLE }, SanitizeAction::Block));
        assert!(!needs_arming(&SanitizeReading { gde: true, ..IDLE }, SanitizeAction::Crypto));
        assert!(!needs_arming(&IDLE, SanitizeAction::Block));
        assert!(!needs_arming(&SanitizeReading { sos: 0, gde: true, ..IDLE }, SanitizeAction::Block));
    }

    #[test]
    fn the_check_after_a_hold_knows_this_sanitize_from_an_older_one() {
        let old = SanitizeReading { sos: 1, gde: false, scdw10: 2, ..IDLE };
        let a = Armed::planned(SanitizeAction::Block, old);
        let still = after_hold(Some(&a), Some(&old)).unwrap().unwrap();
        assert!(still.starts_with("NOT PROVEN") && still.contains("old data"), "{still}");
        assert_eq!(after_hold(Some(&a), Some(&SanitizeReading { gde: true, ..old })), Ok(None));
        assert!(after_hold(Some(&a), Some(&SanitizeReading { gde: true, scdw10: 4, ..old })).unwrap().unwrap().starts_with("NOT PROVEN"));
        // a No-Deallocate Sanitize is never MapIO's
        for r in [SanitizeReading { sos: 4, gde: true, scdw10: 0x202, ..old }, SanitizeReading { sos: 4, gde: true, ..old }, SanitizeReading { gde: true, scdw10: 0x202, ..old }] {
            assert!(after_hold(Some(&a), Some(&r)).unwrap().unwrap().starts_with("NOT PROVEN"), "{r:?}");
        }
        for sos in [2, 3, 7] {
            assert!(after_hold(Some(&a), Some(&SanitizeReading { sos, ..old })).is_err());
        }
        assert!(after_hold(Some(&a), None).is_err());
        // never sanitized and the command was not taken: the disk is not stranded
        let never = SanitizeReading { sos: 0, scdw10: 0, ..old };
        assert!(after_hold(Some(&Armed::planned(SanitizeAction::Crypto, never)), Some(&never)).unwrap().unwrap().starts_with("NOT PROVEN"));
        // a marker without a record proves nothing, and says so
        let blind = after_hold(None, Some(&old)).unwrap().unwrap();
        assert!(blind.starts_with("NOT PROVEN") && blind.contains("old data"), "{blind}");
        assert!(after_hold(None, Some(&never)).is_err());
    }

    #[test]
    fn a_blank_drive_is_recorded_as_it_is_after_the_arming_write() {
        let blank = SanitizeReading { sos: 1, gde: true, scdw10: 2, ..IDLE };
        let a = Armed::planned(SanitizeAction::Block, blank);
        assert!(!a.before.gde);
        assert_eq!(after_hold(Some(&a), Some(&blank)), Ok(None), "erased again");
        assert!(Armed::planned(SanitizeAction::Crypto, blank).before.gde, "another action needs no write");
    }

    #[test]
    fn sense_data_decodes_in_both_formats() {
        let mut fixed = [0u8; 32];
        (fixed[0], fixed[2], fixed[12], fixed[13]) = (0x70, 0x05, 0x20, 0x01);
        assert_eq!(decode_sense(&fixed), Some((5, 0x20, 1)));
        assert_eq!(decode_sense(&[0x72, 0x05, 0x24, 0x00]), Some((5, 0x24, 0)));
        assert_eq!(decode_sense(&[0u8; 32]), None);
    }

    #[test]
    fn an_nvme_status_is_a_refusal_only_when_the_drive_says_it_did_not_start() {
        assert!(SendResult::nvme(Some(0), "").ok);
        // 4000h is the More bit: only the low 11 bits name the status
        for s in [0x1, 0x2, 0x4002, 0x15, 0x123] {
            let r = SendResult::nvme(Some(s), "");
            assert!(!r.ok && r.refused, "{s:x}");
        }
        for s in [0x6, 0x7, 0x1d, 0x370, 0x371] {
            assert!(!SendResult::nvme(Some(s), "").refused, "{s:x}");
        }
        let r = SendResult::nvme(None, "EINTR");
        assert!(!r.ok && !r.refused && r.text.contains("EINTR"));
    }

    #[test]
    fn limits_follow_the_drives_estimate_for_the_action() {
        assert_eq!(time_limit_secs(SanitizeAction::Block, &IDLE), 690);
        assert_eq!(time_limit_secs(SanitizeAction::Crypto, &IDLE), 630);
        let none = SanitizeReading { est_block_secs: None, est_crypto_secs: Some(0), ..IDLE };
        assert_eq!((time_limit_secs(SanitizeAction::Block, &none), stall_limit_secs(SanitizeAction::Crypto, &none)), (86_400, 900));
        assert_eq!((send_timeout_secs(630), send_timeout_secs(999_999)), (1800, 108_000));
    }

    #[test]
    fn the_format_override_is_matched_by_vendor() {
        let e = vec!["VEN_8086&DEV_0975&REV_03 1".to_string()];
        assert!(crypto_goes_out_as_format(&e, 0x8086) && !crypto_goes_out_as_format(&e, 0x1987) && !crypto_goes_out_as_format(&[], 0x8086));
    }
}

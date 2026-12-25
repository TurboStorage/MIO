//! USB to NVMe bridges. Realtek and JMicron pass on a whole 64-byte submission entry in three steps: the entry, the data and
//! the completion. The short forms in `frames` carry little more than an opcode. Only the reads named here can be built.
//!
//! An ASMedia has three such steps too, but one with firmware 181206_81 stopped answering during them while Windows read the
//! same disk. It gets the short form only, where every read is one command.
//!
//! Sources: the steps VLO's tools use on a Realtek, smartmontools (scsinvme.cpp) for JMicron's and for the brands' own USB
//! numbers (drivedb.h), and rtl9210-linux for Realtek's version read.
//!
//! The makers use the same SCSI opcodes for different things: an opcode of Realtek's writes chip memory on an ASMedia, and
//! JMicron's first step resets a SATA drive. So a chip is asked in its own words only when its USB number is known, or when
//! its USB descriptors are the ones of an ASMedia chip.
use crate::frames::{completion, sat_command, AtaRead, BadReply, Command, Reply, Scsi};
use crate::{Driver, Failure, Route};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Realtek,
    Asmedia,
    Jmicron,
}

impl Chip {
    pub fn maker(self) -> &'static str {
        match self {
            Chip::Realtek => "Realtek",
            Chip::Asmedia => "ASMedia",
            Chip::Jmicron => "JMicron",
        }
    }
    /// The routes to try, in order.
    pub fn routes(self) -> &'static [Route] {
        match self {
            Chip::Realtek => &[Route::RealtekFull, Route::RealtekUsb],
            Chip::Asmedia => &[Route::AsmediaUsb],
            Chip::Jmicron => &[Route::JmicronUsb],
        }
    }
}

/// The chip in a USB adapter. The numbers are the chip makers' own and those of brands that put their own number on one.
pub fn chip(driver: &Driver) -> Option<Chip> {
    let usb = driver.usb?;
    let revision = driver.usb_revision;
    Some(match usb {
        (0x0BDA, 0x9210 | 0x9211 | 0x9220) | (0x0DD8, 0x9210) | (0x2EB9, 0x9211) | (0x1DE1, 0xE101) | (0x2174, 0x7010) | (0x21C4, 0xB083) => Chip::Realtek,
        // One Samsung card reader has the number of the T9 and drops off the bus when it is asked.
        (0x04E8, 0x61FD) if revision != Some(0x0100) => return None,
        (0x174C, 0x2362 | 0x2364 | 0x2463)
        | (0x0411, 0x039D)
        | (0x04E8, 0x4001 | 0x61FB | 0x61FD)
        | (0x0781, 0x55A8 | 0x55AE | 0x55AF | 0x55BB)
        | (0x0B05, 0x1932)
        | (0x0BC2, 0xAA1A)
        | (0x1058, 0x266E)
        | (0x14B0, 0x020B)
        | (0x1E91, 0xDE79) => Chip::Asmedia,
        // SATA adapters that kept the number of the NVMe chip.
        (0x152D, 0x0583) if matches!(revision, Some(0x0205 | 0x0414 | 0x3202 | 0x9128)) => return None,
        (0x152D, 0xA583) if revision == Some(0x6204) => return None,
        (0x152D, 0x0581 | 0xA581 | 0xB581 | 0x0583 | 0xA583) | (0x21C4, 0x0003 | 0x0030 | 0xB06A) | (0x30DE, 0x1000) => Chip::Jmicron,
        _ if driver.asmedia_layout => Chip::Asmedia,
        _ => return None,
    })
}

/// Whether the chip's own number is in the list, so that its USB descriptors need not be read.
pub(crate) fn listed(driver: &Driver) -> bool {
    chip(&Driver { asmedia_layout: false, ..driver.clone() }).is_some()
}

/// Both interfaces of an ASM236x: bulk-only with its two endpoints, then UAS with its four.
const ASM_INTERFACES: [u8; 112] = [
    9, 4, 0, 0, 2, 8, 6, 0x50, 0, 7, 5, 0x81, 2, 0, 4, 0, 6, 0x30, 15, 0, 0, 0, 7, 5, 2, 2, 0, 4, 0, 6, 0x30, 15, 0, 0, 0, //
    9, 4, 0, 1, 4, 8, 6, 0x62, 0, 7, 5, 0x81, 2, 0, 4, 0, 6, 0x30, 15, 5, 0, 0, 4, 0x24, 3, 0, 7, 5, 2, 2, 0, 4, 0, 6, 0x30, 15, 5, 0, 0, 4, 0x24, 4, 0, //
    7, 5, 0x83, 2, 0, 4, 0, 6, 0x30, 15, 5, 0, 0, 4, 0x24, 2, 0, 7, 5, 4, 2, 0, 4, 0, 6, 0x30, 0, 0, 0, 0, 4, 0x24, 1, 0,
];
/// Its device capabilities up to the speeds of the present link.
const ASM_CAPABILITIES: [u8; 17] = [7, 16, 2, 0x1E, 0xF4, 0, 0, 10, 16, 3, 0, 14, 0, 1, 10, 0xFF, 7];

/// The first half of `asmedia_layout`. Only a device that passes it is asked for its capabilities.
pub fn asmedia_interfaces(configuration: &[u8]) -> bool {
    configuration.get(9..) == Some(&ASM_INTERFACES[..])
}
/// Whether a USB device describes itself exactly as an ASMedia NVMe bridge does.
pub fn asmedia_layout(configuration: &[u8], capabilities: &[u8]) -> bool {
    asmedia_interfaces(configuration) && capabilities.get(5..22) == Some(&ASM_CAPABILITIES[..])
}

/// The answer of `asmedia_layout` for each adapter as it was plugged in. Its descriptors never change, so it is asked for
/// them once. A failed question is asked again the next time, but never after the adapter went silent.
static LAYOUTS: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

/// What a device's own description says about the chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    Asmedia,
    Other,
    /// It could be an ASMedia, but this user may not read enough to be sure. Nothing can be sent to it either.
    #[cfg_attr(windows, allow(dead_code))]
    NeedsRights,
}

pub(crate) fn asmedia_once(driver: &Driver, ask: impl FnOnce() -> Option<Layout>) -> bool {
    let layouts = || LAYOUTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(known) = layouts().get(&driver.plugged) {
        return *known;
    }
    let start = Instant::now();
    let answer = if is_silent(driver) { None } else { ask() };
    // A description that came, but late, is used; the adapter is sent nothing after it.
    if start.elapsed() >= SLOW {
        silence(driver);
    }
    match answer {
        Some(Layout::NeedsRights) => return true,
        Some(known) => { layouts().insert(driver.plugged.clone(), known == Layout::Asmedia); }
        None => { after_failure(driver, start.elapsed(), false, Failure::Refused); }
    }
    answer == Some(Layout::Asmedia)
}

/// The answer of a question that has no time limit of its own, asked on a thread of its own and waited for `SLOW`. A
/// question that never returns keeps that thread and holds up nothing else.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn within_slow<T: Send + 'static>(ask: impl FnOnce() -> Option<T> + Send + 'static) -> Option<T> {
    let (answer, got) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = answer.send(ask());
    });
    got.recv_timeout(SLOW).ok().flatten()
}

/// A Realtek bridge's own firmware version, not the drive's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// Complete commands work from 1.27 on. Older firmware would take the steps for NVMe opcodes.
    pub fn too_old(self) -> bool {
        self < Version(1, 27, 0)
    }
}
impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

pub fn version_command() -> Scsi {
    let mut cdb = vec![0u8; 16];
    (cdb[0], cdb[4], cdb[12]) = (0xE2, 0xA5, 20);
    Scsi { cdb, out: None, length: 20 }
}

/// Major, minor and build, each in four bytes. A version that cannot be real is none.
pub fn version(data: &[u8]) -> Option<Version> {
    let word = |at: usize| data.get(at..at + 4).map(|four| u32::from_le_bytes([four[0], four[1], four[2], four[3]])).filter(|value| *value < 1000);
    Some(Version(word(0).filter(|major| *major > 0)?, word(4)?, word(8)?))
}

/// A read that only a complete command can carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Full {
    Nvme(Command),
    /// The list of security protocols, or TCG Level 0 Discovery.
    SecurityReceive { protocol: u8, spsp: u16, length: u16 },
    /// The fixed request a Phison controller wants right before its information page. It carries no data.
    PhisonRequest,
    PhisonPage,
    SiliconMotionPage { page: u32, length: usize },
}

/// The largest data step VLO's tools send.
const MOST: usize = 4096;
/// A JMicron hangs or returns wrong data when one log read is longer.
const JMICRON_LOG: usize = 512;

impl Full {
    pub fn length(self) -> usize {
        match self {
            Full::Nvme(command) => command.length(),
            Full::SecurityReceive { length, .. } => usize::from(length),
            Full::PhisonRequest => 0,
            Full::PhisonPage => 4096,
            Full::SiliconMotionPage { length, .. } => length,
        }
    }
    fn entry(self) -> Option<[u8; 64]> {
        let mut entry = [0u8; 64];
        let mut word = |at: usize, value: u32| entry[at..at + 4].copy_from_slice(&value.to_le_bytes());
        match self {
            Full::Nvme(command) => return command.valid().then(|| command.submission()),
            Full::SecurityReceive { protocol, spsp, length } => {
                if !matches!((protocol, spsp, length), (0, 0, 512) | (1, 1, 2048)) {
                    return None;
                }
                word(0, 0x82);
                word(40, u32::from(protocol) << 24 | u32::from(spsp) << 8);
                word(44, u32::from(length));
            }
            // The last word of both is the controller's check value over the entry.
            Full::PhisonRequest => {
                word(0, 0xD0);
                word(52, 0xFAEF_FE6F);
                word(60, 0xD291_0000);
            }
            Full::PhisonPage => {
                word(0, 0xD2);
                word(40, 1024);
                word(48, 0x80);
                word(60, 0x0972_0000);
            }
            Full::SiliconMotionPage { page, length } => {
                if !matches!((page, length), (0x40, 2048) | (0x41 | 0x48 | 0x141, 4096)) {
                    return None;
                }
                word(0, 0xC2);
                word(40, length as u32 / 4);
                word(48, page);
                word(52, u32::from(page == 0x40));
            }
        }
        Some(entry)
    }
    /// The read as a JMicron can take it. The error and self-test logs are cut to their newest entries.
    fn for_jmicron(self) -> Option<Self> {
        match self {
            Full::Nvme(Command::Log { id, length }) if length > JMICRON_LOG => matches!(id, 1 | 6).then_some(Full::Nvme(Command::Log { id, length: JMICRON_LOG })),
            other => Some(other),
        }
    }
}

/// The three steps for one read: the entry goes to the bridge, the data comes back, then the completion.
pub fn steps(chip: Chip, full: Full) -> Option<[Scsi; 3]> {
    let full = if chip == Chip::Jmicron { full.for_jmicron()? } else { full };
    let entry = full.entry()?;
    // What is behind the drive's answer in a data step is left over from earlier reads. It is cut off again.
    let length = full.length().div_ceil(512) * 512;
    if full.length() > MOST {
        return None;
    }
    let read = u8::from(length > 0);
    Some(match chip {
        Chip::Realtek => {
            let cdb = |opcode: u8, length: usize, step: u8| {
                let mut cdb = vec![0u8; 16];
                cdb[0] = opcode;
                cdb[1..3].copy_from_slice(&(length as u16).to_le_bytes());
                cdb[3] = step;
                cdb
            };
            let mut data = cdb(if length > 0 { 0xE4 } else { 0xE5 }, length, 0xF8);
            data[6] = read;
            [
                Scsi { cdb: cdb(0xE5, 64, 0xF7), out: Some(entry.to_vec()), length: 0 },
                Scsi { cdb: data, out: None, length },
                Scsi { cdb: cdb(0xE4, 16, 0xF9), out: None, length: 16 },
            ]
        }
        Chip::Asmedia => return None,
        Chip::Jmicron => {
            let mut packet = vec![0u8; 512];
            packet[..4].copy_from_slice(b"NVME");
            packet[8..72].copy_from_slice(&entry);
            let cdb = |step: u8, bytes: usize| {
                let mut cdb = vec![0u8; 12];
                (cdb[0], cdb[1]) = (0xA1, 0x80 | step);
                cdb[3..6].copy_from_slice(&(bytes as u32).to_be_bytes()[1..]);
                cdb
            };
            [
                Scsi { cdb: cdb(0, 512), out: Some(packet), length: 0 },
                Scsi { cdb: cdb(1 + read, length), out: None, length },
                Scsi { cdb: cdb(15, 512), out: None, length: 512 },
            ]
        }
    })
}

pub fn reply(chip: Chip, full: Full, data: &[u8], end: &[u8]) -> Result<Reply, BadReply> {
    let mut entry = [0u8; 16];
    let mut length = full.length();
    match (chip, end.len()) {
        // The bridge's own page: its mark, then the result at 8 and the last word of the completion at 20.
        (Chip::Jmicron, 24..) if end.starts_with(b"NVME") => {
            entry[..4].copy_from_slice(&end[8..12]);
            entry[12..].copy_from_slice(&end[20..24]);
            length = full.for_jmicron().ok_or(BadReply::Malformed)?.length();
        }
        (Chip::Realtek, 16) => entry.copy_from_slice(end),
        _ => return Err(BadReply::Malformed),
    }
    let dw0 = completion(&entry)?;
    let mut data = data.get(..length).ok_or(BadReply::Malformed)?.to_vec();
    // A shortened error log stays short: what was not read is not made up. The self-test log has one fixed length and keeps
    // 28 bytes for each entry behind its first four, so the last one is not whole.
    if length < full.length() && matches!(full, Full::Nvme(Command::Log { id: 6, .. })) {
        data.truncate(4 + 28 * 18);
        data.resize(full.length(), 0);
    }
    Ok(Reply { data, dw0 })
}

/// An adapter that takes this long over a command or over describing itself is left alone: a working one answers in a few
/// thousandths of a second.
pub const SLOW: Duration = Duration::from_millis(900);

/// How long an adapter is left alone after it was slow or did not answer: longer each time it happens again in a row.
const WAITS: [Duration; 3] = [Duration::from_secs(60), Duration::from_secs(5 * 60), Duration::from_secs(15 * 60)];

/// How often in a row an adapter was slow or silent, and until when it is left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Quiet {
    times: usize,
    until: Instant,
}

impl Quiet {
    /// The wait after one more slow answer at `now`. One that comes while a wait runs belongs to the same trouble.
    fn after(earlier: Option<Quiet>, now: Instant) -> Quiet {
        match earlier {
            Some(quiet) if quiet.until > now => quiet,
            earlier => {
                let times = earlier.map_or(0, |quiet| quiet.times) + 1;
                Quiet { times, until: now + WAITS[times.min(WAITS.len()) - 1] }
            }
        }
    }
    fn left(self, now: Instant) -> Option<Duration> {
        self.until.checked_duration_since(now).filter(|left| !left.is_zero())
    }
}

/// USB adapters that were slow or did not answer, each as it was plugged in. One that answers in time again, or is
/// plugged in again, is forgotten.
static SILENT: Mutex<BTreeMap<String, Quiet>> = Mutex::new(BTreeMap::new());

fn silent() -> MutexGuard<'static, BTreeMap<String, Quiet>> {
    SILENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How long the adapter is still left alone; None when it may be asked.
pub fn quiet_for(driver: &Driver) -> Option<Duration> {
    driver.usb?;
    silent().get(&driver.plugged).and_then(|quiet| quiet.left(Instant::now()))
}
pub fn is_silent(driver: &Driver) -> bool {
    quiet_for(driver).is_some()
}
/// Lets the next question through at once, as when the user asks again. The wait after another slow answer stays the
/// longer one.
pub fn retry_now(driver: &Driver) {
    if let Some(quiet) = silent().get_mut(&driver.plugged) {
        quiet.until = Instant::now();
    }
}
fn silence(driver: &Driver) {
    if driver.usb.is_some() {
        let mut all = silent();
        let quiet = Quiet::after(all.get(&driver.plugged).copied(), Instant::now());
        all.insert(driver.plugged.clone(), quiet);
    }
}
fn answered(driver: &Driver) {
    if driver.usb.is_some() {
        silent().remove(&driver.plugged);
    }
}

/// What a failed command to a USB adapter means. One that took too long closes the adapter for this program.
pub(crate) fn after_failure(driver: &Driver, took: Duration, timed_out: bool, failure: Failure) -> Failure {
    if driver.usb.is_none() || !timed_out && took < SLOW {
        return failure;
    }
    silence(driver);
    Failure::Silent
}

/// What the holder of a turn is doing.
#[derive(Clone, Copy)]
enum Running {
    Nothing,
    /// A command of the crate went out at this time.
    Command(Instant),
    /// A question another program carries, with its own time limit, is out. It can take many seconds.
    Outside,
}

/// The adapters a command sequence is running on.
static TURNS: Mutex<BTreeMap<String, (ThreadId, Running)>> = Mutex::new(BTreeMap::new());
static FREED: Condvar = Condvar::new();

fn turns() -> MutexGuard<'static, BTreeMap<String, (ThreadId, Running)>> {
    TURNS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The sole right to send to one adapter until it is dropped. A bridge takes several commands for one read, and another
/// sender's command between them would change what the next one returns.
pub struct Turn(Option<String>);

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(key) = &self.0 {
            turns().remove(key);
            FREED.notify_all();
        }
    }
}

/// Waits for the adapter. `own` names a drive without one that still takes several commands for a read; such a drive is
/// waited for too, and with an empty name it is not. A waiter does not stay behind an adapter that went silent or has not
/// answered the present command for `SLOW`. Behind a question another program carries nobody waits: the adapter is busy.
pub fn turn(driver: &Driver, own: &str) -> Result<Turn, Failure> {
    let key = match driver.usb {
        Some(_) => driver.plugged.clone(),
        None if own.is_empty() => return Ok(Turn(None)),
        None => format!("own {own}"),
    };
    let mut held = turns();
    loop {
        if is_silent(driver) {
            return Err(Failure::Silent);
        }
        match held.get(&key) {
            None => break,
            // The caller holds it already, so waiting would never end.
            Some((holder, _)) if *holder == std::thread::current().id() => return Err(Failure::Busy),
            Some((_, Running::Command(sent))) if driver.usb.is_some() && sent.elapsed() >= SLOW => {
                silence(driver);
                return Err(Failure::Silent);
            }
            Some((_, Running::Outside)) => return Err(Failure::Busy),
            Some(_) => held = FREED.wait_timeout(held, Duration::from_millis(20)).unwrap_or_else(|poisoned| poisoned.into_inner()).0,
        }
    }
    held.insert(key.clone(), (std::thread::current().id(), Running::Nothing));
    Ok(Turn(Some(key)))
}

impl Turn {
    fn mark(&self, running: Running) {
        if let Some(key) = &self.0 {
            if let Some(held) = turns().get_mut(key) {
                held.1 = running;
            }
        }
    }
    fn timed<T>(&self, ask: impl FnOnce() -> T) -> T {
        self.mark(Running::Command(Instant::now()));
        let answer = ask();
        self.mark(Running::Nothing);
        answer
    }
    /// Sends one command, unless the adapter was slow or silent before: then `send` is not called. A slow answer is still
    /// used, and nothing goes out after it. A drive that is not behind a USB adapter is sent everything.
    pub fn send<T>(&self, driver: &Driver, send: impl FnOnce() -> Result<T, Failure>) -> Result<T, Failure> {
        if is_silent(driver) {
            return Err(Failure::Silent);
        }
        let start = Instant::now();
        match self.timed(send) {
            Ok(answer) => {
                if start.elapsed() >= SLOW {
                    silence(driver);
                } else {
                    answered(driver);
                }
                Ok(answer)
            }
            Err(failure) => Err(after_failure(driver, start.elapsed(), false, failure)),
        }
    }
}

/// One command of its own, in its turn.
pub fn paced<T>(driver: &Driver, send: impl FnOnce() -> Result<T, Failure>) -> Result<T, Failure> {
    turn(driver, "")?.send(driver, send)
}

/// Whether another program's question to the adapter is out, so that nothing else can be asked of it for now.
pub fn is_busy(driver: &Driver) -> bool {
    driver.usb.is_some() && matches!(turns().get(&driver.plugged), Some((_, Running::Outside)))
}

/// A page from a short command: all of it, or nothing.
pub(crate) fn whole(mut data: Vec<u8>, length: usize) -> Result<Reply, Failure> {
    if data.len() < length {
        return Err(Failure::Refused);
    }
    data.truncate(length);
    Ok(Reply { data, dw0: 0 })
}

/// A question another program puts to the adapter, in its turn. Its start-up is part of the time, so only reaching
/// `limit` counts against the adapter. None when the adapter is left alone, and `ask` is then not called.
pub fn outside<T>(driver: &Driver, limit: Duration, ask: impl FnOnce() -> T) -> Option<T> {
    let turn = turn(driver, "").ok()?;
    let start = Instant::now();
    turn.mark(Running::Outside);
    let answer = ask();
    if start.elapsed() >= limit {
        silence(driver);
    }
    Some(answer)
}

type Sender<'a> = &'a dyn Fn(&[Scsi]) -> Result<Vec<Vec<u8>>, Failure>;

/// What is known about the bridge of one opened drive. Each question is asked once.
#[derive(Default)]
pub(crate) struct Bridge {
    version: Cell<Option<Result<Version, Failure>>>,
    ready: Cell<Option<Result<(), Failure>>>,
}

impl Bridge {
    pub(crate) fn version(&self, chip: Chip, send: Sender) -> Result<Version, Failure> {
        if chip != Chip::Realtek {
            return Err(Failure::Refused);
        }
        if let Some(known) = self.version.get() {
            return known;
        }
        let answer = send(&[version_command()]).and_then(|answers| version(&answers[0]).ok_or(Failure::Refused));
        if answer != Err(Failure::Busy) {
            self.version.set(Some(answer));
        }
        answer
    }
    /// Whether complete commands may go out at all.
    fn ready(&self, chip: Chip, send: Sender) -> Result<(), Failure> {
        if let Some(known) = self.ready.get() {
            return known;
        }
        let answer = match chip {
            Chip::Realtek => self.version(chip, send).and_then(|version| if version.too_old() { Err(Failure::Refused) } else { Ok(()) }),
            Chip::Asmedia => Err(Failure::Refused),
            // Some of these chips take SATA drives too, and for those the first step means a reset. Only a chip that does not
            // know the ATA command at all has no SATA drive behind it. Any other answer proves nothing.
            Chip::Jmicron => match send(&[sat_command(AtaRead::Identify)]) {
                Err(Failure::UnknownCommand) => Ok(()),
                Ok(_) => Err(Failure::Refused),
                Err(other) => Err(other),
            },
        };
        if answer != Err(Failure::Busy) {
            self.ready.set(Some(answer));
        }
        answer
    }
    pub(crate) fn full(&self, chip: Chip, full: Full, send: Sender) -> Result<Reply, Failure> {
        let steps = steps(chip, full).ok_or(Failure::Refused)?;
        self.ready(chip, send)?;
        let answers = send(&steps)?;
        reply(chip, full, &answers[1], &answers[2]).map_err(|bad| match bad {
            BadReply::Drive { kind, code } => Failure::Drive { kind, code },
            BadReply::Driver(_) | BadReply::Malformed => Failure::Refused,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn talk(chip: Chip, full: Full, answer: impl Fn(&Scsi) -> Result<Vec<u8>, Failure>) -> (Result<Reply, Failure>, Vec<u8>) {
        let asked = RefCell::new(Vec::new());
        let send = |commands: &[Scsi]| {
            commands.iter().map(|command| { asked.borrow_mut().push(command.cdb[0]); answer(command) }).collect()
        };
        let reply = Bridge::default().full(chip, full, &send);
        (reply, asked.into_inner())
    }
    const PAGE: &[u8] = include_bytes!("../fixtures/rtl9210-identify.bin");
    const IDENTIFY: Full = Full::Nvme(Command::IdentifyController);

    #[test]
    fn a_sata_drive_behind_a_jmicron_never_gets_the_step_that_resets_it() {
        let mut sector = vec![0u8; 512];
        for word in 10..47 {
            (sector[word * 2], sector[word * 2 + 1]) = (b'A', b'B');
        }
        // A whole answer, an empty one, and a drive that is not ready for an answer yet.
        for first in [Ok(sector), Ok(vec![0u8; 512]), Err(Failure::Refused), Err(Failure::Denied)] {
            let (reply, asked) = talk(Chip::Jmicron, IDENTIFY, |command| if command.cdb[0] == 0x85 { first.clone() } else { Ok(vec![0; command.length]) });
            assert_eq!((reply.is_err(), asked), (true, vec![0x85]), "{first:?}");
        }
        let (reply, asked) = talk(Chip::Jmicron, IDENTIFY, |command| match (command.cdb[0], command.cdb[1]) {
            (0x85, _) => Err(Failure::UnknownCommand),
            (_, 0x82) => Ok(PAGE.to_vec()),
            (_, 0x8F) => Ok([&b"NVME"[..], &[0; 508]].concat()),
            _ => Ok(Vec::new()),
        });
        assert_eq!((reply.unwrap().data, asked), (PAGE.to_vec(), vec![0x85, 0xA1, 0xA1, 0xA1]));
    }
    #[test]
    fn a_bridge_that_does_not_answer_is_left_alone_and_one_plugged_in_again_is_not() {
        let first = Driver { usb: Some((0x152D, 0x0583)), plugged: "made-up adapter, first time".into(), ..Default::default() };
        let quick = Duration::from_millis(3);
        assert_eq!(after_failure(&first, quick, false, Failure::Refused), Failure::Refused);
        assert!(!is_silent(&first));
        assert_eq!(after_failure(&first, Duration::from_secs(10), false, Failure::Refused), Failure::Silent);
        assert!(is_silent(&first) && !is_silent(&Driver { plugged: "made-up adapter, second time".into(), ..first.clone() }));
        let timed = Driver { plugged: "another made-up adapter".into(), ..first.clone() };
        assert_eq!((after_failure(&timed, quick, true, Failure::Refused), is_silent(&timed)), (Failure::Silent, true));
        // A drive on its own link is none of this.
        assert_eq!(after_failure(&Driver { usb: None, ..first }, Duration::from_secs(10), true, Failure::Refused), Failure::Refused);

        let (reply, asked) = talk(Chip::Jmicron, IDENTIFY, |_| Err(Failure::Silent));
        assert_eq!((reply, asked), (Err(Failure::Silent), vec![0x85]), "nothing goes out after the first silence");
    }
    #[test]
    fn the_wait_grows_with_each_slow_answer_in_a_row() {
        let start = Instant::now();
        let minute = Duration::from_secs(60);
        let first = Quiet::after(None, start);
        assert_eq!((first.times, first.left(start)), (1, Some(minute)));
        // Everyone who waited behind the same hung command reports it: that is one trouble, not several.
        assert_eq!(Quiet::after(Some(first), start + minute / 2), first);
        assert_eq!(first.left(start + minute), None);
        let second = Quiet::after(Some(first), start + minute * 2);
        assert_eq!((second.times, second.left(start + minute * 2)), (2, Some(minute * 5)));
        let third = Quiet::after(Some(second), start + minute * 10);
        assert_eq!((third.times, third.left(start + minute * 10)), (3, Some(minute * 15)));
        let fourth = Quiet::after(Some(third), start + minute * 30);
        assert_eq!((fourth.times, fourth.left(start + minute * 30)), (4, Some(minute * 15)));
    }
    #[test]
    fn a_left_alone_adapter_is_asked_again_and_an_answer_in_time_clears_it() {
        let adapter = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up adapter, sleeps once".into(), ..Default::default() };
        after_failure(&adapter, Duration::ZERO, true, Failure::Refused);
        assert!(quiet_for(&adapter).is_some_and(|left| left <= WAITS[0]));
        assert_eq!(paced(&adapter, || -> Result<(), Failure> { panic!("sent") }), Err(Failure::Silent));
        retry_now(&adapter);
        assert!(!is_silent(&adapter));
        // Slow again: left alone for the longer time.
        after_failure(&adapter, Duration::ZERO, true, Failure::Refused);
        assert!(quiet_for(&adapter).is_some_and(|left| left > WAITS[0]));
        retry_now(&adapter);
        assert_eq!(paced(&adapter, || Ok(())), Ok(()));
        after_failure(&adapter, Duration::ZERO, true, Failure::Refused);
        assert!(quiet_for(&adapter).is_some_and(|left| left <= WAITS[0]), "an answer in time starts over");
    }
    #[test]
    fn a_slow_adapter_is_sent_nothing_more_while_it_is_left_alone() {
        let adapter = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up slow adapter, first time".into(), ..Default::default() };
        let sent = Cell::new(0);
        let ask = |driver: &Driver, takes: Duration| paced(driver, || {
            sent.set(sent.get() + 1);
            std::thread::sleep(takes);
            Ok::<_, Failure>(())
        });
        assert_eq!(ask(&adapter, Duration::ZERO), Ok(()));
        assert_eq!(ask(&adapter, SLOW), Ok(()), "the slow answer itself is used");
        assert_eq!((ask(&adapter, Duration::ZERO), sent.get()), (Err(Failure::Silent), 2), "nothing more goes out");
        let again = Driver { plugged: "made-up slow adapter, second time".into(), ..adapter };
        assert_eq!(ask(&again, Duration::ZERO), Ok(()));
        let own_link = Driver::default();
        assert_eq!((ask(&own_link, SLOW), ask(&own_link, Duration::ZERO)), (Ok(()), Ok(())));
    }
    #[test]
    fn no_command_of_another_sender_gets_between_the_commands_of_one_read() {
        let adapter = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up shared adapter".into(), ..Default::default() };
        let sent = Mutex::new(Vec::new());
        let read = |name: char| {
            let turn = turn(&adapter, "").unwrap();
            for _ in 0..3 {
                turn.send(&adapter, || {
                    sent.lock().unwrap().push(name);
                    std::thread::sleep(Duration::from_millis(15));
                    Ok::<_, Failure>(())
                }).unwrap();
            }
        };
        std::thread::scope(|threads| {
            threads.spawn(|| read('a'));
            threads.spawn(|| read('b'));
        });
        let sent: String = sent.into_inner().unwrap().into_iter().collect();
        assert!(sent == "aaabbb" || sent == "bbbaaa", "{sent}");
    }
    #[test]
    fn a_waiter_does_not_stay_behind_an_adapter_that_does_not_answer() {
        let adapter = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up hanging adapter".into(), ..Default::default() };
        let (out, has_gone) = std::sync::mpsc::channel();
        std::thread::scope(|threads| {
            threads.spawn(|| {
                let turn = turn(&adapter, "").unwrap();
                turn.send(&adapter, || {
                    out.send(()).unwrap();
                    std::thread::sleep(SLOW * 4);
                    Ok::<_, Failure>(())
                })
            });
            has_gone.recv().unwrap();
            let start = Instant::now();
            assert_eq!(paced(&adapter, || -> Result<(), Failure> { panic!("sent") }), Err(Failure::Silent));
            assert!(start.elapsed() < SLOW * 3 && is_silent(&adapter), "{:?}", start.elapsed());
        });
    }
    #[test]
    fn another_programs_question_counts_against_the_adapter_only_at_its_limit() {
        let adapter = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up adapter, asked from outside".into(), ..Default::default() };
        assert_eq!(outside(&adapter, SLOW * 3, || std::thread::sleep(SLOW)), Some(()));
        assert!(!is_silent(&adapter));
        assert_eq!(outside(&adapter, Duration::from_millis(5), || std::thread::sleep(Duration::from_millis(20))), Some(()));
        assert!(is_silent(&adapter));
        assert_eq!(outside(&adapter, SLOW, || panic!("asked")), None::<()>);
    }
    #[test]
    fn the_holder_of_a_turn_is_not_given_a_second_one() {
        // On a thread of its own, so that waiting for itself fails the test instead of hanging it.
        let (done, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let adapter = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up adapter, looked at twice".into(), ..Default::default() };
            let first = turn(&adapter, "").unwrap();
            let idle = turn(&adapter, "").err();
            let inside = first.send(&adapter, || Ok::<_, Failure>(turn(&adapter, "").err()));
            done.send((idle, inside, is_silent(&adapter))).unwrap();
        });
        let answer = got.recv_timeout(SLOW * 3).expect("the second turn does not wait for the first");
        assert_eq!(answer, (Some(Failure::Busy), Ok(Some(Failure::Busy)), false));
    }

    #[test]
    fn a_busy_adapter_is_not_a_refusal_and_is_asked_again_at_once() {
        let adapter = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up busy adapter".into(), ..Default::default() };
        let (started, has_started) = std::sync::mpsc::channel();
        let (end, may_end) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|threads| {
            let adapter = &adapter;
            threads.spawn(move || outside(adapter, Duration::from_secs(60), move || { started.send(()).unwrap(); may_end.recv().unwrap(); }));
            has_started.recv().unwrap();
            assert!(is_busy(&adapter));
            assert_eq!(paced(&adapter, || -> Result<(), Failure> { panic!("sent") }), Err(Failure::Busy));
            end.send(()).unwrap();
        });
        assert!(!is_busy(&adapter) && !is_silent(&adapter));
        assert_eq!(paced(&adapter, || Ok(())), Ok(()));
    }
    #[test]
    fn a_short_command_gives_the_whole_page_or_nothing() {
        assert_eq!(whole(vec![7; 600], 512).map(|reply| reply.data.len()), Ok(512));
        assert_eq!(whole(vec![7; 511], 512), Err(Failure::Refused));
        assert_eq!(whole(Vec::new(), 512), Err(Failure::Refused));
    }
    #[test]
    fn a_completion_that_came_short_is_not_an_answer() {
        assert_eq!(reply(Chip::Realtek, IDENTIFY, PAGE, &[0; 16]).map(|reply| reply.data.len()), Ok(4096));
        for (data, end) in [(PAGE, &[][..]), (PAGE, &[0; 15][..]), (&PAGE[..4095], &[0; 16][..]), (&[][..], &[0; 16][..])] {
            assert_eq!(reply(Chip::Realtek, IDENTIFY, data, end), Err(BadReply::Malformed));
        }
        assert_eq!(reply(Chip::Jmicron, IDENTIFY, PAGE, b"NVME"), Err(BadReply::Malformed));
    }
    #[test]
    fn descriptors_are_asked_for_once_until_the_adapter_is_plugged_in_again() {
        let asked = Cell::new(0);
        let ask = |answer| { asked.set(asked.get() + 1); answer };
        let adapter = |plugged: &str| Driver { usb: Some((0x1234, 0x5678)), plugged: plugged.into(), ..Default::default() };
        let (a, b, c) = (adapter("made-up adapter A"), adapter("made-up adapter B"), adapter("made-up adapter C"));
        let (yes, no) = (Some(Layout::Asmedia), Some(Layout::Other));
        assert!(asmedia_once(&a, || ask(yes)) && asmedia_once(&a, || ask(no)));
        assert!(!asmedia_once(&b, || ask(no)) && !asmedia_once(&b, || ask(yes)));
        assert_eq!(asked.get(), 2);
        assert!(asmedia_once(&adapter("made-up adapter A, second time"), || ask(yes)));
        // Named without proof only so that rights can be asked for. With them it is looked at again.
        let rights = adapter("made-up adapter, needs rights");
        assert!(asmedia_once(&rights, || Some(Layout::NeedsRights)) && !asmedia_once(&rights, || no));
        // One that hangs on the question is not asked a second time.
        let slow = adapter("made-up adapter, hangs");
        assert!(!asmedia_once(&slow, || { std::thread::sleep(SLOW); None }) && is_silent(&slow));
        assert!(!asmedia_once(&slow, || panic!("asked again")));
        // A question that failed says nothing, so it is asked again, but not once the adapter is silent.
        assert!(!asmedia_once(&c, || ask(None)));
        assert_eq!(asked.get(), 4);
        after_failure(&c, Duration::ZERO, true, Failure::Refused);
        assert!(!asmedia_once(&c, || ask(yes)));
        assert_eq!(asked.get(), 4);
        after_failure(&a, Duration::ZERO, true, Failure::Refused);
        assert!(asmedia_once(&a, || ask(None)), "what is known stays known");
        let late = adapter("made-up adapter, answers late");
        assert!(asmedia_once(&late, || { std::thread::sleep(SLOW); Some(Layout::Asmedia) }) && is_silent(&late));
    }
    #[test]
    fn a_description_that_never_comes_is_waited_for_only_so_long() {
        let adapter = Driver { usb: Some((0x1234, 0x5678)), plugged: "made-up adapter, never describes itself".into(), ..Default::default() };
        let start = Instant::now();
        assert!(!asmedia_once(&adapter, || within_slow(|| {
            std::thread::sleep(SLOW * 3);
            Some(Layout::Asmedia)
        })));
        assert!(start.elapsed() < SLOW * 2 && is_silent(&adapter), "{:?}", start.elapsed());
        assert!(!asmedia_once(&adapter, || panic!("asked again")));
        assert_eq!(within_slow(|| Some(Layout::Other)), Some(Layout::Other));
    }
    #[test]
    fn an_asmedia_is_never_sent_a_command_in_several_steps() {
        assert_eq!(talk(Chip::Asmedia, IDENTIFY, |_| Ok(Vec::new())), (Err(Failure::Refused), vec![]));
    }
}

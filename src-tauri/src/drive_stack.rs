//! What the details of one drive show beyond its driver: filter drivers or layers, the computer memory the drive borrows,
//! and each link on its own. Reads only, made when details open and kept for as long as the same drive stays there.
//!
//! Host memory layouts: NVMe Base Specification, Identify Controller bytes 272-275 (HMPRE) and 276-279 (HMMIN) in units
//! of 4 KiB; Get Features 0Dh, completion dword 0 bit 0 (enabled), and the Host Memory Buffer Attributes data with the
//! size in memory pages at bytes 0-3 and the number of descriptor entries at bytes 12-15. Windows and Linux both set
//! drives up with 4 KiB pages.
use crate::drive_query::DriverInfo;
use drive_routes::cable::{self, Cable};
use drive_routes::stack::{Filter, Filters};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::BTreeMap;

/// A filter driver (Windows) or a layer (Linux, named by kind only).
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Layer {
    pub service: String,
    pub description: String,
    pub maker: String,
    pub version: String,
    /// Part of the system itself.
    pub built_in: bool,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Layers {
    pub disk: Vec<Layer>,
    pub volumes: Vec<Layer>,
}

/// Each fact on its own; None is "not known", never "no".
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct HostMemory {
    /// What the drive asks for at best; 0 when it asks for none.
    pub wanted_kib: Option<u64>,
    pub least_kib: Option<u64>,
    pub on: Option<bool>,
    pub got_kib: Option<u64>,
    pub pieces: Option<u32>,
    /// Who said whether it is on: "drive" or "system".
    pub source: Option<&'static str>,
    /// Why something here is not known.
    pub reason: Option<String>,
    /// Read in a way that was not yet tried on a real drive.
    pub experimental: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct CableInfo {
    /// "USB" or "Thunderbolt".
    pub kind: &'static str,
    pub name: String,
    pub lane_mbps: Option<u32>,
    pub lanes: Option<u32>,
    /// Thunderbolt generations of the enclosure and of the far end of its cable.
    pub enclosure: Option<String>,
    pub port: Option<String>,
    /// Several Thunderbolt devices are listed and the system does not say which holds this drive.
    pub several: bool,
}

/// The PCIe link of the drive itself: generation and lanes, now and at most.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Pcie {
    pub speed: Option<u32>,
    pub width: Option<u32>,
    pub max_speed: Option<u32>,
    pub max_width: Option<u32>,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct DriveStack {
    pub driver: DriverInfo,
    /// "Windows" or "Linux".
    pub system: &'static str,
    /// None when the system did not list what sits on the drive.
    pub filters: Option<Layers>,
    /// None for a drive that is not NVMe.
    pub host_memory: Option<HostMemory>,
    /// The drive is behind a USB adapter.
    pub usb: bool,
    pub cable: Option<CableInfo>,
    pub pcie: Option<Pcie>,
    /// Why there is no PCIe link to show.
    pub pcie_reason: Option<String>,
    /// Why what is shown is not all new, or not all there, in words that can be shown as they are.
    pub old_because: Option<String>,
}

/// The drive the details were asked for, as the disk list names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Expected {
    pub model: String,
    pub serial: String,
}

/// Whether the drive found under the asked number or name is the one that was listed. The list's model has passed
/// through `plain_model`, so both are passed through it. A serial counts only when both sides have one.
fn same_drive(expected: &Expected, model: &str, serial: &str) -> bool {
    let plain = |text: &str| drive_routes::pages::plain_model(text.trim(), None).trim().to_string();
    let (listed, now) = (expected.serial.trim(), serial.trim());
    if !listed.is_empty() && !now.is_empty() && listed != now {
        return false;
    }
    // A disk that tells no model is listed under its number.
    model.trim().is_empty() || plain(model) == plain(&expected.model)
}

const BEFORE_RUN: &str = "From before the benchmark that is running. Open the details again after it.";

/// Why the drive's USB adapter gave nothing new: `left` is how long it is still left alone.
fn adapter_reason(left: Option<std::time::Duration>, busy: bool) -> Option<String> {
    match left {
        Some(left) => {
            let minutes = left.as_secs().div_ceil(60).max(1);
            Some(format!("The USB adapter was slow or did not answer, so it is not asked for about {minutes} min. Temperature and health are missing until then, and other readings from it are earlier ones. Opening the details again asks at once."))
        }
        None => busy.then(|| "Another question is out to the USB adapter, so what it tells is from an earlier reading.".to_string()),
    }
}

const OTHER_DRIVE: &str = "Another drive is there now. Open the details again.";
const NO_PCIE_LINK: &str = "The system does not list this drive's PCIe link.";

/// The last details of each disk number or name, with the drive they were asked for.
static LAST: Mutex<BTreeMap<String, (Expected, DriveStack)>> = Mutex::new(BTreeMap::new());

/// While a benchmark runs the drive is not opened: the last details of the same drive are shown, marked as from before.
/// Otherwise `ask` reads them.
fn gated(target: &str, expected: &Expected, running: &dyn Fn() -> bool, ask: impl FnOnce() -> Result<DriveStack, String>) -> Result<DriveStack, String> {
    if running() {
        let kept = LAST.lock().get(target).filter(|kept| kept.0 == *expected).map(|kept| kept.1.clone());
        return kept.map(|stack| DriveStack { old_because: Some(BEFORE_RUN.into()), ..stack }).ok_or_else(|| BUSY.to_string());
    }
    let stack = ask()?;
    // Details an adapter gave no new answer for do not replace whole ones.
    if stack.old_because.is_none() {
        LAST.lock().insert(target.to_string(), (expected.clone(), stack.clone()));
    }
    Ok(stack)
}

/// The details of `target`, a disk number on Windows and a /dev name on Linux, for the drive `expected` names. `running`
/// says whether a benchmark is measuring.
#[cfg(any(windows, target_os = "linux"))]
pub fn read(target: &str, expected: &Expected, running: &dyn Fn() -> bool) -> Result<DriveStack, String> {
    gated(target, expected, running, || fresh(target, expected, running))
}

pub fn layers(found: Filters) -> Layers {
    let one = |f: &Filter| Layer { service: f.service.clone(), description: f.description.clone(), maker: f.maker.clone(), version: f.version.clone(), built_in: f.built_in() };
    Layers { disk: found.disk.iter().map(one).collect(), volumes: found.volumes.iter().map(one).collect() }
}

pub fn cable_info(found: Cable) -> CableInfo {
    let (rate, name) = (found.rate(), found.name());
    let (kind, enclosure, port, several) = match found {
        Cable::Usb { .. } => ("USB", None, None, false),
        Cable::Thunderbolt { device, port, several, .. } => ("Thunderbolt", device.map(cable::generation), port.map(cable::generation), several),
    };
    CableInfo { kind, name, lane_mbps: rate.map(|r| r.lane_mbps), lanes: rate.map(|r| r.lanes), enclosure, port, several }
}

/// The four facts about host memory. `identify` is the drive's Identify Controller page, or why there is none. `feature`
/// is Get Features 0Dh and is only asked of a drive whose page asks for memory. `system` is what the operating system
/// itself notes about it (Linux).
pub fn host_memory(identify: Result<&[u8], String>, feature: impl FnOnce() -> Result<(u32, Vec<u8>), String>, system: Option<bool>) -> HostMemory {
    let word = |data: &[u8], at: usize| data.get(at..at + 4).map(|part| u32::from_le_bytes([part[0], part[1], part[2], part[3]]));
    let mut out = HostMemory { on: system, source: system.map(|_| "system"), ..Default::default() };
    let page = identify.and_then(|page| word(page, 272).zip(word(page, 276)).ok_or_else(|| "The drive's own page is too short.".to_string()));
    let (wanted, least) = match page {
        Ok(asked) => asked,
        Err(why) => {
            out.reason = Some(why);
            return out;
        }
    };
    out.wanted_kib = Some(u64::from(wanted) * 4);
    out.least_kib = Some(u64::from(least) * 4);
    if wanted == 0 {
        return HostMemory { wanted_kib: Some(0), least_kib: out.least_kib, ..Default::default() };
    }
    match feature() {
        Ok((value, data)) => {
            let on = value & 1 == 1;
            let size = word(&data, 0).filter(|pages| on && data.len() >= 16 && *pages != 0);
            (out.on, out.source) = (Some(on), Some("drive"));
            out.got_kib = size.map(|pages| u64::from(pages) * 4);
            out.pieces = size.and(word(&data, 12));
        }
        Err(why) => out.reason = Some(why),
    }
    out
}

/// Whether this way of asking for host memory was tried on a real drive: Microsoft's classic NVMe path, and a Realtek
/// USB bridge of the one kind.
#[cfg(any(windows, test))]
fn memory_seen(route: drive_routes::Route, driver: &drive_routes::Driver) -> bool {
    use drive_routes::Route;
    match route {
        Route::AdapterQuery | Route::DeviceQuery => driver.service.eq_ignore_ascii_case("stornvme") && !driver.native_nvme(),
        Route::RealtekUsb | Route::RealtekFull => driver.usb == Some((0x0BDA, 0x9210)),
        _ => false,
    }
}

/// Host memory as each drive last told it in full: the drive it was, and the answer. It is the one part that costs the
/// drive a command; the rest is asked of the system each time.
static SEEN: Mutex<BTreeMap<String, (String, HostMemory)>> = Mutex::new(BTreeMap::new());

const BUSY: &str = "A benchmark is running, so the drive is not asked. Open the details again after it.";

/// The kept answer for this drive, or a new one from `ask`, which is not called while a benchmark runs. An answer with
/// anything unknown in it is asked again the next time. With `again`, the drive is asked even when an answer is kept, and
/// the kept one stands in if the new one is not whole.
fn remembered(target: &str, who: &str, busy: bool, again: bool, ask: impl FnOnce() -> HostMemory) -> HostMemory {
    let kept = SEEN.lock().get(target).filter(|kept| kept.0 == who).map(|kept| kept.1.clone());
    match kept {
        Some(answer) if busy || !again => return answer,
        None if busy => return HostMemory { reason: Some(BUSY.into()), ..Default::default() },
        _ => {}
    }
    let answer = ask();
    if answer.reason.is_none() {
        SEEN.lock().insert(target.to_string(), (who.to_string(), answer.clone()));
        return answer;
    }
    kept.unwrap_or(answer)
}

/// The details of `PhysicalDrive<target>`.
#[cfg(windows)]
fn fresh(target: &str, expected: &Expected, running: &dyn Fn() -> bool) -> Result<DriveStack, String> {
    use drive_routes::Command;
    let number: u32 = target.parse().map_err(|_| "Not a drive number.".to_string())?;
    let mut drive = crate::drive_query::open(number)?;
    let again = drive_routes::bridge::is_silent(&drive.driver) && !running();
    if again {
        // Asking for the details is asking the adapter again. It is opened anew: it was not asked to describe itself.
        drive_routes::bridge::retry_now(&drive.driver);
        drive = crate::drive_query::open(number)?;
    }
    if !same_drive(expected, &drive.listed.model, &drive.listed.serial) {
        return Err(OTHER_DRIVE.into());
    }
    let who = format!("{}|{}|{}", drive.listed.model, drive.listed.serial, drive.driver.plugged);
    // STORAGE_BUS_TYPE: 1 SCSI, 3 ATA, 7 USB, 8 RAID, 11 SATA, 17 NVMe. NVMe drives behind other drivers show as 1 or 8.
    let bus = drive.listed.bus;
    let usb = drive.driver.usb.is_some();
    let bridge = drive_routes::bridge::chip(&drive.driver).is_some();
    let nvme = bus == 17 || (!usb && matches!(bus, 1 | 8));
    let mut stack = DriveStack {
        driver: DriverInfo::new(&drive.driver),
        system: "Windows",
        filters: drive.filters().map(layers),
        usb,
        cable: drive.cable().map(cable_info),
        ..Default::default()
    };
    if nvme || bridge {
        stack.host_memory = Some(remembered(target, &who, running(), again, || {
            let answer = drive.read(Command::IdentifyController);
            let untried = answer.as_ref().is_ok_and(|(route, _)| !memory_seen(*route, &drive.driver));
            let page = answer.map(|(_, reply)| reply.data).map_err(|why| why.to_string());
            let ask = || {
                if running() {
                    return Err(BUSY.to_string());
                }
                drive.read(Command::Feature { id: 0x0D, select: 0, length: 4096 }).map(|(_, reply)| (reply.dw0, reply.data)).map_err(|why| why.to_string())
            };
            HostMemory { experimental: untried, ..host_memory(page.as_deref().map_err(Clone::clone), ask, None) }
        }));
    } else if usb {
        stack.host_memory = Some(HostMemory { reason: Some("This USB adapter does not pass on the drive's own page.".into()), ..Default::default() });
    }
    if usb {
        stack.pcie_reason = Some("The USB adapter hides the drive's own link.".into());
    } else if stack.driver.hides_drive {
        stack.pcie_reason = Some("The storage driver hides the drive's own PCIe link.".into());
    } else if nvme {
        stack.pcie = drive.link.map(|l| Pcie { speed: l.speed, width: l.width, max_speed: l.max_speed, max_width: l.max_width });
        stack.pcie_reason = stack.pcie.is_none().then(|| NO_PCIE_LINK.into());
    } else {
        stack.pcie_reason = Some("This drive is not on PCIe itself.".into());
    }
    stack.old_because = adapter_reason(drive_routes::bridge::quiet_for(&drive.driver), drive_routes::bridge::is_busy(&drive.driver));
    Ok(stack)
}

/// A whole disk's name under /sys/block, such as "nvme0n1" or "sda". Anything else never reaches a path.
#[cfg(any(target_os = "linux", test))]
pub fn block_name(target: &str) -> Result<&str, String> {
    let name = target.strip_prefix("/dev/").unwrap_or(target);
    if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err("Not a disk name.".into());
    }
    Ok(name)
}

/// The details of `/dev/<target>`.
#[cfg(target_os = "linux")]
fn fresh(target: &str, expected: &Expected, running: &dyn Fn() -> bool) -> Result<DriveStack, String> {
    use drive_routes::Command;
    let name = block_name(target)?;
    let open = || drive_routes::Drive::open(&format!("/dev/{name}")).map_err(|why| why.to_string());
    let mut drive = open()?;
    let again = drive_routes::bridge::is_silent(&drive.driver) && !running();
    if again {
        // Asking for the details is asking the adapter again. It is opened anew: it was not asked to describe itself.
        drive_routes::bridge::retry_now(&drive.driver);
        drive = open()?;
    }
    if !same_drive(expected, &drive.listed.model, &drive.listed.serial) {
        return Err(OTHER_DRIVE.into());
    }
    let who = format!("{}|{}|{}", drive.listed.model, drive.listed.serial, drive.driver.plugged);
    let usb = drive.driver.usb.is_some();
    let nvme = drive.listed.bus == 17;
    let mut info = DriverInfo::new(&drive.driver);
    info.hides_drive = false;
    let mut stack = DriveStack { driver: info, system: "Linux", filters: drive.filters().map(layers), usb, cable: drive.cable().map(cable_info), ..Default::default() };
    if nvme || drive_routes::bridge::chip(&drive.driver).is_some() {
        let sys = std::path::Path::new("/sys");
        // The kernel writes 1 once the drive took the memory. It gives no size.
        let system = crate::manifest::linux_admin_controller(sys, name)
            .and_then(|controller| std::fs::read_to_string(sys.join("class/nvme").join(controller).join("hmb")).ok())
            .map(|on| on.trim() == "1");
        let busy = running();
        let mut memory = remembered(name, &who, busy, again, || {
            let page = drive.read(Command::IdentifyController).map(|(_, reply)| reply.data).map_err(|why| why.to_string());
            let ask = || {
                if running() {
                    return Err(BUSY.to_string());
                }
                drive.read(Command::Feature { id: 0x0D, select: 0, length: 4096 }).map(|(_, reply)| (reply.dw0, reply.data)).map_err(|why| why.to_string())
            };
            let answer = host_memory(page.as_deref().map_err(Clone::clone), ask, system);
            HostMemory { experimental: answer.source == Some("drive"), ..answer }
        });
        // The kernel's note is a file, so it is there while the drive is left alone.
        if busy && memory.on.is_none() {
            (memory.on, memory.source) = (system, system.map(|_| "system"));
        }
        stack.host_memory = Some(memory);
    } else if usb {
        stack.host_memory = Some(HostMemory { reason: Some("This USB adapter does not pass on the drive's own page.".into()), ..Default::default() });
    }
    if usb {
        stack.pcie_reason = Some("The USB adapter hides the drive's own link.".into());
    } else if nvme {
        stack.pcie = crate::drive_query::linux_pcie_files(name).map(|[speed, width, max_speed, max_width]| Pcie {
            speed: crate::drive_query::pcie_generation(&speed),
            width: width.trim().parse().ok().filter(|lanes| (1..=32).contains(lanes)),
            max_speed: crate::drive_query::pcie_generation(&max_speed),
            max_width: max_width.trim().parse().ok().filter(|lanes| (1..=32).contains(lanes)),
        });
        stack.pcie_reason = stack.pcie.is_none().then(|| NO_PCIE_LINK.into());
    } else {
        stack.pcie_reason = Some("This drive is not on PCIe itself.".into());
    }
    stack.old_because = adapter_reason(drive_routes::bridge::quiet_for(&drive.driver), drive_routes::bridge::is_busy(&drive.driver));
    Ok(stack)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An Identify Controller page that asks for `wanted` and at least `least`, in units of 4 KiB.
    fn page(wanted: u32, least: u32) -> Vec<u8> {
        let mut page = vec![0u8; 4096];
        page[272..276].copy_from_slice(&wanted.to_le_bytes());
        page[276..280].copy_from_slice(&least.to_le_bytes());
        page
    }

    /// Host Memory Buffer Attributes: size in pages at byte 0, number of descriptor entries at byte 12.
    fn attributes(pages: u32, pieces: u32) -> Vec<u8> {
        let mut data = vec![0u8; 4096];
        data[0..4].copy_from_slice(&pages.to_le_bytes());
        data[12..16].copy_from_slice(&pieces.to_le_bytes());
        data
    }

    #[test]
    fn host_memory_is_four_separate_facts() {
        let on = host_memory(Ok(&page(16384, 512)), || Ok((1, attributes(16384, 2))), None);
        assert_eq!((on.wanted_kib, on.least_kib, on.on, on.got_kib, on.pieces, on.source), (Some(65536), Some(2048), Some(true), Some(65536), Some(2), Some("drive")));
        let off = host_memory(Ok(&page(16384, 512)), || Ok((0, attributes(16384, 2))), Some(true));
        assert_eq!((off.on, off.got_kib, off.pieces, off.source), (Some(false), None, None, Some("drive")));
        // On with no data says nothing about the size.
        let unsized_answer = host_memory(Ok(&page(16384, 0)), || Ok((1, Vec::new())), None);
        assert_eq!((unsized_answer.on, unsized_answer.got_kib), (Some(true), None));
    }

    #[test]
    fn a_drive_that_asks_for_none_is_not_asked_about_it() {
        let none = host_memory(Ok(&page(0, 0)), || panic!("asked"), Some(false));
        assert_eq!((none.wanted_kib, none.on, none.reason), (Some(0), None, None));
    }

    #[test]
    fn what_could_not_be_read_stays_unknown_with_the_reason() {
        let refused = host_memory(Ok(&page(16384, 0)), || Err("refused".into()), None);
        assert_eq!((refused.wanted_kib, refused.on, refused.reason.as_deref()), (Some(65536), None, Some("refused")));
        // Without the drive's page the system's own note still says whether it is on.
        let system = host_memory(Err("needs rights".into()), || panic!("asked"), Some(true));
        assert_eq!((system.wanted_kib, system.on, system.source, system.reason.as_deref()), (None, Some(true), Some("system"), Some("needs rights")));
        let short = host_memory(Ok(&[0u8; 100]), || panic!("asked"), None);
        assert!(short.wanted_kib.is_none() && short.reason.is_some());
    }

    #[test]
    fn a_cable_keeps_its_speed_and_ends_apart() {
        let usb = cable_info(Cable::Usb { rate: Some(cable::Rate { lane_mbps: 10_000, lanes: 2 }) });
        assert_eq!((usb.kind, usb.name.as_str(), usb.lane_mbps, usb.lanes, usb.enclosure), ("USB", "USB 3.2 Gen 2x2", Some(10_000), Some(2), None));
        let thunderbolt = cable_info(Cable::Thunderbolt { device: Some(3), port: None, rate: None, several: false });
        assert_eq!((thunderbolt.kind, thunderbolt.enclosure.as_deref(), thunderbolt.port, thunderbolt.lane_mbps), ("Thunderbolt", Some("Thunderbolt 3"), None, None));
    }

    #[test]
    fn host_memory_counts_as_tried_only_where_it_was_read_on_a_drive() {
        use drive_routes::{Driver, Route};
        let classic = Driver { service: "stornvme".into(), ..Default::default() };
        let realtek = Driver { service: "UASPStor".into(), usb: Some((0x0BDA, 0x9210)), ..Default::default() };
        assert!(memory_seen(Route::AdapterQuery, &classic) && memory_seen(Route::RealtekFull, &realtek));
        let other = Driver { usb: Some((0x174C, 0x2362)), ..realtek.clone() };
        let intel = Driver { service: "iaStorVD".into(), ..Default::default() };
        assert!(!memory_seen(Route::AsmediaUsb, &other) && !memory_seen(Route::IntelRst, &intel));
        assert!(!memory_seen(Route::JmicronUsb, &other) && !memory_seen(Route::AdapterQuery, &intel));
    }

    #[test]
    fn only_a_whole_answer_is_kept_and_a_running_benchmark_leaves_the_drive_alone() {
        let whole = || HostMemory { wanted_kib: Some(0), ..Default::default() };
        let part = || HostMemory { reason: Some("refused".into()), ..Default::default() };
        assert_eq!(remembered("made-up 1", "a", true, false, || panic!("asked during a benchmark")).reason.as_deref(), Some(BUSY));
        assert_eq!(remembered("made-up 1", "a", false, false, part), part());
        assert_eq!(remembered("made-up 1", "a", false, false, whole), whole());
        assert_eq!(remembered("made-up 1", "a", true, false, || panic!("asked again")), whole());
        // Another drive under the same number is asked for itself.
        assert_eq!(remembered("made-up 1", "b", false, false, part), part());
    }

    fn named(model: &str, serial: &str) -> Expected {
        Expected { model: model.into(), serial: serial.into() }
    }

    #[test]
    fn during_a_benchmark_the_drive_is_not_opened_and_older_facts_are_marked() {
        let drive = named("made-up model", "S1");
        let running = || true;
        let asked = gated("made-up target", &drive, &running, || panic!("opened"));
        assert_eq!(asked.err().as_deref(), Some(BUSY));
        let facts = DriveStack { usb: true, ..Default::default() };
        assert_eq!(gated("made-up target", &drive, &|| false, || Ok(facts.clone())), Ok(facts.clone()));
        assert_eq!(gated("made-up target", &drive, &running, || panic!("opened")), Ok(DriveStack { old_because: Some(BEFORE_RUN.into()), ..facts.clone() }));
        // Details with something missing do not replace the whole ones.
        let partial = DriveStack { old_because: Some("slow".into()), ..Default::default() };
        assert_eq!(gated("made-up target", &drive, &|| false, || Ok(partial.clone())), Ok(partial));
        assert_eq!(gated("made-up target", &drive, &running, || panic!("opened")).map(|stack| stack.usb), Ok(true));
        // Another drive listed under the same number gets nothing of the first one's.
        assert!(gated("made-up target", &named("made-up model", "S2"), &running, || panic!("opened")).is_err());
    }

    #[test]
    fn the_reason_says_when_the_adapter_is_asked_again() {
        let reason = adapter_reason(Some(std::time::Duration::from_secs(290)), false).unwrap();
        assert!(reason.contains("about 5 min") && reason.contains("asks at once"), "{reason}");
        assert!(adapter_reason(Some(std::time::Duration::from_secs(1)), false).unwrap().contains("about 1 min"));
        assert!(adapter_reason(None, true).unwrap().contains("Another question"));
        assert_eq!(adapter_reason(None, false), None);
    }

    #[test]
    fn asked_again_the_drive_is_asked_and_the_kept_answer_stands_in() {
        let whole = HostMemory { wanted_kib: Some(4), ..Default::default() };
        let part = HostMemory { reason: Some("silent".into()), ..Default::default() };
        assert_eq!(remembered("made-up again", "a", false, false, || whole.clone()), whole);
        assert_eq!(remembered("made-up again", "a", false, true, || part.clone()), whole);
        assert_eq!(remembered("made-up again", "a", true, true, || panic!("asked during a benchmark")), whole);
        let newer = HostMemory { wanted_kib: Some(8), ..Default::default() };
        assert_eq!(remembered("made-up again", "a", false, true, || newer.clone()), newer);
    }

    #[test]
    fn only_the_listed_drive_is_described() {
        let listed = named("Vendor Model 1", "S1");
        assert!(same_drive(&listed, "Vendor Model 1 ", "S1"));
        assert!(!same_drive(&listed, "Vendor Model 1", "S2"));
        assert!(!same_drive(&listed, "Vendor Model 2", "S1"));
        // A USB disk on Linux often has no serial on one side.
        assert!(same_drive(&named("Vendor Model 1", ""), "Vendor Model 1", "S1") && same_drive(&listed, "Vendor Model 1", ""));
        assert!(same_drive(&named("Disk 3", ""), "", ""));
    }

    #[test]
    fn only_a_plain_disk_name_is_taken() {
        assert_eq!(block_name("/dev/nvme0n1"), Ok("nvme0n1"));
        assert_eq!(block_name("sda"), Ok("sda"));
        for bad in ["", "/dev/", "../sda", "/dev/disk/by-id/x", "sda b"] {
            assert!(block_name(bad).is_err(), "{bad:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn unit_tests_never_reach_a_drive() {
        let drive = named("made-up", "made-up");
        assert!(read("0", &drive, &|| false).is_err());
        assert!(read("zero", &drive, &|| false).is_err());
    }
}

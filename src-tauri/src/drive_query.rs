//! Drive reads that work whichever storage driver serves the disk, and what is known about that driver.
//!
//! The `drive-routes` crate finds a way to each drive once and remembers it; every page is checked against the drive that
//! was asked for. Here are only the calls MapIO makes and the record the screen shows. Reads only.
use serde::Serialize;

/// The storage driver of one disk and the way MapIO reads the drive through it.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct DriverInfo {
    /// Plain name, such as "Intel's RST driver".
    pub name: String,
    /// Two or three words for a list of drives, such as "StorNVMe, classic" or "nvmedisk, native NVMe".
    pub short: String,
    /// The way a read or write takes, in one or two sentences.
    pub path: String,
    /// The driver on the drive's controller.
    pub service: String,
    pub version: String,
    pub maker: String,
    /// The driver on the disk itself.
    pub disk_service: String,
    pub disk_version: String,
    pub disk_maker: String,
    /// How the drive's own pages are read; None while nothing was read yet.
    pub route: Option<String>,
    /// The route is built from published structures and was not yet run on real hardware.
    pub experimental: bool,
    /// Why the drive's own pages are not read.
    pub note: Option<String>,
    /// The driver shows its own controller in place of the drive's, so the PCIe link is not the drive's.
    pub hides_drive: bool,
}

impl DriverInfo {
    pub fn new(driver: &drive_routes::Driver) -> Self {
        Self {
            name: driver.plain_name(),
            short: driver.short_path(),
            path: driver.path(),
            service: driver.service.clone(),
            version: driver.version.clone(),
            maker: driver.maker.clone(),
            disk_service: driver.disk.service.clone(),
            disk_version: driver.disk.version.clone(),
            disk_maker: driver.disk.maker.clone(),
            // A USB adapter always stands in front of its drive; its own link is shown, so there is nothing to take out.
            hides_drive: driver.hides_drive && driver.usb.is_none(),
            ..Default::default()
        }
    }
}

/// What a run record keeps about the software between the programs and a drive. None where the system did not tell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DriverRecord {
    pub driver: Option<String>,
    pub version: Option<String>,
    pub filters: Option<String>,
}

pub fn record_from(driver: &drive_routes::Driver, filters: Option<&drive_routes::stack::Filters>) -> DriverRecord {
    let part = |service: &str, version: &str| {
        let file = if service.eq_ignore_ascii_case("disk") || service.eq_ignore_ascii_case("nvmedisk") { format!("{service}.sys") } else { service.to_string() };
        let version = if version.is_empty() { "(version not reported)" } else { version };
        (!service.is_empty()).then(|| format!("{file} {version}"))
    };
    let other_disk = !driver.disk.service.eq_ignore_ascii_case(&driver.service);
    let versions: Vec<String> = [part(&driver.service, &driver.version), part(&driver.disk.service, &driver.disk.version).filter(|_| other_disk)].into_iter().flatten().collect();
    // A layer of Linux has no version of its own, so its kind stands there.
    let one = |f: &drive_routes::stack::Filter| match (f.version.is_empty(), f.description.is_empty()) {
        (false, _) => format!("{} {}", f.service, f.version),
        (true, false) => format!("{} ({})", f.service, f.description),
        (true, true) => f.service.clone(),
    };
    let list = |all: &[drive_routes::stack::Filter]| if all.is_empty() { "none".to_string() } else { all.iter().map(one).collect::<Vec<_>>().join(", ") };
    DriverRecord {
        driver: (!driver.service.is_empty()).then(|| driver.short_path()),
        version: (!versions.is_empty()).then(|| versions.join("; ")),
        filters: filters.map(|f| format!("disk: {}; volumes: {}", list(&f.disk), list(&f.volumes))),
    }
}

/// A refusal that says nothing about the drive or its route, so it is not kept.
#[cfg(windows)]
fn passing<T>(answer: &Result<T, drive_routes::Refusal>) -> bool {
    matches!(answer, Err(drive_routes::Refusal::AdapterBusy | drive_routes::Refusal::AdapterSilent))
}

/// What a kept fact about a disk number belongs to: the drive, and for a USB adapter the time it was plugged in.
#[cfg(any(windows, test))]
pub fn who_of(model: &str, serial: &str, plugged: &str) -> String {
    format!("{model}|{serial}|{plugged}")
}

/// The same for the driver, from what the disk listing says of the disk.
#[cfg(any(windows, test))]
pub fn listing_key(model: &str, serial: &str, bus: &str, size: u64, plugged: &str) -> String {
    format!("{model}|{serial}|{bus}|{size}|{plugged}")
}

/// The USB adapter disk number `n` is behind, None for a disk without one. What `look` found is kept for every disk and
/// believed only while `same` says that the disk which held the number is still there. A failed look-up is an error and
/// is not kept.
#[cfg(any(windows, test))]
fn kept_sender(
    kept: &std::sync::Mutex<std::collections::BTreeMap<u32, drive_routes::Driver>>,
    n: u32,
    same: impl FnOnce(&drive_routes::Driver) -> bool,
    look: impl FnOnce() -> Result<drive_routes::Driver, String>,
) -> Result<Option<drive_routes::Driver>, String> {
    let all = || kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let usb = |driver: drive_routes::Driver| driver.usb.is_some().then_some(driver);
    let earlier = all().get(&n).cloned();
    if let Some(driver) = earlier {
        if same(&driver) {
            return Ok(usb(driver));
        }
        all().remove(&n);
    }
    let driver = look()?;
    all().insert(n, driver.clone());
    Ok(usb(driver))
}

/// Whether a refusal is the adapter rule's, or that of a disk whose attachment is not known.
#[cfg(windows)]
pub(crate) fn is_adapter_refusal(why: &str) -> bool {
    use drive_routes::Refusal::{AdapterBusy, AdapterSilent, UnknownAttachment};
    [AdapterBusy, AdapterSilent, UnknownAttachment].iter().any(|refusal| why.contains(&refusal.to_string()))
}

/// One read a caller carries itself, under the rule every read of a USB adapter follows. `usb` is the adapter the disk is
/// behind, None for a disk without one, which is asked as it is. Otherwise `send` is called in the adapter's turn, and
/// not at all while it is left alone, is busy, or is no longer the one that was looked at.
#[cfg(any(windows, test))]
fn through<T>(usb: Option<&drive_routes::Driver>, still_there: impl FnOnce(&drive_routes::Driver) -> bool, send: impl FnOnce() -> Option<T>) -> Option<T> {
    let Some(driver) = usb else { return send() };
    if !still_there(driver) {
        return None;
    }
    drive_routes::bridge::paced(driver, || send().ok_or(drive_routes::Failure::Refused)).ok()
}

/// The right to ask one opened disk several things, held while it is open. Every question to a disk behind a USB
/// adapter goes out in the adapter's turn and is timed on its own, so nothing follows a slow or unanswered one. A disk
/// without such an adapter, and a `direct` one, is asked as it is.
#[cfg(windows)]
pub(crate) struct Look(Option<(drive_routes::bridge::Turn, drive_routes::Driver)>);

#[cfg(windows)]
impl Look {
    pub(crate) fn direct() -> Self {
        Look(None)
    }

    /// `usb` is the adapter the disk is behind. The error is why it is not asked.
    pub(crate) fn begin(usb: Option<&drive_routes::Driver>, still_there: impl FnOnce(&drive_routes::Driver) -> bool) -> Result<Self, String> {
        let Some(driver) = usb else { return Ok(Self::direct()) };
        if !still_there(driver) {
            return Err(drive_routes::Refusal::NoDisk.to_string());
        }
        let turn = drive_routes::bridge::turn(driver, "").map_err(left_alone)?;
        Ok(Look(Some((turn, driver.clone()))))
    }

    pub(crate) fn send<T>(&self, send: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let Some((turn, driver)) = &self.0 else { return send() };
        let mut said = None;
        turn.send(driver, || send().map_err(|why| {
            said = Some(why);
            drive_routes::Failure::Refused
        }))
        .map_err(|failure| said.unwrap_or_else(|| left_alone(failure)))
    }
}

#[cfg(windows)]
fn left_alone(failure: drive_routes::Failure) -> String {
    match failure {
        drive_routes::Failure::Busy => drive_routes::Refusal::AdapterBusy,
        _ => drive_routes::Refusal::AdapterSilent,
    }
    .to_string()
}

/// The link and protocol labels of a disk whose driver hides the drive. The PCIe link found there belongs to the RAID or
/// VMD controller, and "SATA" is a guess from the driver's name, so an NVMe drive gets neither.
pub fn labels_behind_driver(bus: &str, driver: &DriverInfo, link: &str, protocol: &str) -> (String, String) {
    if !driver.hides_drive {
        return (link.to_string(), protocol.to_string());
    }
    match bus {
        "NVMe" => (String::new(), format!("NVMe ({})", driver.service)),
        _ if link.starts_with("PCIe") => (String::new(), protocol.to_string()),
        _ => (link.to_string(), protocol.to_string()),
    }
}

/// The PCIe generation of a sysfs link speed such as "16.0 GT/s PCIe".
#[cfg(any(target_os = "linux", test))]
pub fn pcie_generation(text: &str) -> Option<u32> {
    match text.split_whitespace().next() {
        Some("2.5") => Some(1),
        Some("5.0" | "5") => Some(2),
        Some("8.0" | "8") => Some(3),
        Some("16.0" | "16") => Some(4),
        Some("32.0" | "32") => Some(5),
        Some("64.0" | "64") => Some(6),
        _ => None,
    }
}

/// "PCIe 4.0 ×4" from sysfs `current_link_speed` ("16.0 GT/s PCIe") and `current_link_width` ("4"), with the maximum
/// when the link runs below it. Empty when the files do not say.
#[cfg(any(target_os = "linux", test))]
pub fn link_label(speed: &str, width: &str, max_speed: &str, max_width: &str) -> String {
    let generation = pcie_generation;
    let lanes = |text: &str| text.trim().parse::<u32>().ok().filter(|n| (1..=32).contains(n));
    let (Some(now), Some(wide)) = (generation(speed), lanes(width)) else { return String::new() };
    match (generation(max_speed), lanes(max_width)) {
        (Some(top), Some(most)) if now < top || wide < most => format!("PCIe {now}.0 ×{wide} (max {top}.0 ×{most})"),
        _ => format!("PCIe {now}.0 ×{wide}"),
    }
}

#[cfg(windows)]
mod win {
    use super::{DriverInfo, DriverRecord};
    use drive_routes::{ata, AtaRead, Command, Drive, Route};
    use parking_lot::Mutex;
    use std::collections::HashMap;

    /// What the first read of a disk found: its name and number, the route, and the reason when there is none.
    #[derive(Clone)]
    struct Learned {
        who: String,
        route: Option<Route>,
        experimental: bool,
        note: Option<String>,
    }
    static LEARNED: Mutex<Option<HashMap<u32, Learned>>> = Mutex::new(None);
    /// The driver of each present disk, read once when it arrives: what the listing said of the disk, its name and number
    /// as the driver query gives them, and the driver.
    static DRIVERS: Mutex<Option<HashMap<u32, (String, String, DriverInfo, drive_routes::Driver)>>> = Mutex::new(None);

    fn who(drive: &Drive) -> String {
        super::who_of(&drive.listed.model, &drive.listed.serial, &drive.driver.plugged)
    }
    fn learn(n: u32, drive: &Drive, route: Option<Route>, note: Option<String>) {
        let experimental = route.is_some_and(|route| !route.proven_through(&drive.driver));
        LEARNED.lock().get_or_insert_with(HashMap::new).insert(n, Learned { who: who(drive), route, experimental, note });
    }

    /// Unit tests read no drive but the one that holds the test folder.
    #[cfg(test)]
    fn may_open(n: u32) -> bool {
        std::env::var_os("MAPIO_TEST_DIR").is_some_and(|dir| crate::drive_thermal::win::disk_number(std::path::Path::new(&dir)) == Some(n))
    }
    #[cfg(not(test))]
    fn may_open(_: u32) -> bool {
        true
    }

    pub(crate) fn open(n: u32) -> Result<Drive, String> {
        if !may_open(n) {
            return Err("tests read no drive but the test drive".into());
        }
        Drive::open(n).map_err(|why| why.to_string())
    }

    /// One read from `PhysicalDrive<n>`: completion dword 0 and the data.
    pub fn read(n: u32, command: Command) -> Result<(u32, Vec<u8>), String> {
        let mut drive = open(n)?;
        let answer = drive.read(command);
        let route = drive.found().map(|found| found.route);
        if !super::passing(&route) {
            learn(n, &drive, route.as_ref().ok().copied(), route.err().map(|why| why.to_string()));
        }
        answer.map(|(_, reply)| (reply.dw0, reply.data)).map_err(|why| why.to_string())
    }

    /// The route Windows' own disk query is, for the reads the crate has no command for. Any other driver may answer such
    /// a query with a page nobody asked for.
    pub fn plain_query_works(n: u32) -> bool {
        open(n).ok().and_then(|mut drive| drive.found().ok().map(|found| found.route)).is_some_and(|route| matches!(route, Route::AdapterQuery | Route::DeviceQuery))
    }

    /// Which namespace of its drive this disk is, when the drive can have several and the identifier tells.
    pub fn nsid_of(n: u32) -> Option<u32> {
        open(n).ok()?.found().ok()?.nsid
    }

    /// Finds the route of an NVMe drive once, so the driver line can show it.
    pub fn learn_route(n: u32) {
        let Ok(mut drive) = open(n) else { return };
        let known = LEARNED.lock().as_ref().and_then(|all| all.get(&n)).is_some_and(|earlier| earlier.who == who(&drive));
        if !known {
            let route = drive.found().map(|found| found.route);
            if !super::passing(&route) {
                learn(n, &drive, route.as_ref().ok().copied(), route.err().map(|why| why.to_string()));
            }
        }
    }

    /// The driver of `PhysicalDrive<n>`, with the route an earlier read found. It is looked up once while `seen` (what
    /// the disk listing says of the disk) stays the same. Sends the drive nothing.
    pub fn driver_of(n: u32, seen: &str) -> Option<DriverInfo> {
        let kept = DRIVERS.lock().as_ref().and_then(|all| all.get(&n)).filter(|kept| kept.0 == seen).map(|kept| (kept.1.clone(), kept.2.clone(), kept.3.clone()));
        let (who, mut info, driver) = match kept {
            Some(kept) => kept,
            None => {
                let drive = open(n).ok()?;
                let found = (who(&drive), DriverInfo::new(&drive.driver), drive.driver.clone());
                DRIVERS.lock().get_or_insert_with(HashMap::new).insert(n, (seen.to_string(), found.0.clone(), found.1.clone(), found.2.clone()));
                found
            }
        };
        if let Some(earlier) = LEARNED.lock().as_ref().and_then(|all| all.get(&n)).filter(|earlier| earlier.who == who) {
            info.route = earlier.route.map(|route| route.name().to_string());
            info.experimental = earlier.experimental;
            info.note = earlier.note.clone();
        }
        // Told as it is now, not as it was when the driver was read.
        if drive_routes::bridge::is_silent(&driver) {
            info.note = Some(drive_routes::Refusal::AdapterSilent.to_string());
        }
        Some(info)
    }

    /// What was found about each disk number that was asked about. Kept so that a reading in the middle of a measurement
    /// does not walk the device tree.
    static SENDERS: std::sync::Mutex<std::collections::BTreeMap<u32, drive_routes::Driver>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

    pub fn forget_senders() {
        SENDERS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clear();
    }

    /// The USB adapter `PhysicalDrive<n>` is behind (see `kept_sender`), or why that is not known. Sends the drive nothing.
    pub fn usb_sender(n: u32) -> Result<Option<drive_routes::Driver>, String> {
        super::kept_sender(&SENDERS, n, drive_routes::still_plugged, || open(n).map(|drive| drive.driver.clone()))
    }

    /// One read of `PhysicalDrive<n>` that a caller carries itself. See `through`. Nothing is sent to a disk that could
    /// not be looked at: it may be behind an adapter that is to be left alone.
    pub fn usb_paced<T>(n: u32, send: impl FnOnce() -> Option<T>) -> Option<T> {
        super::through(usb_sender(n).ok()?.as_ref(), drive_routes::still_plugged, send)
    }

    /// Forgets the drivers of disks that are gone, so one that arrives under the same number is looked at again.
    pub fn keep_drivers(present: &[u32]) {
        forget_senders();
        if let Some(all) = DRIVERS.lock().as_mut() {
            all.retain(|n, _| present.contains(n));
        }
    }

    /// The driver and filters of `PhysicalDrive<n>` for a run record, read at that moment. Sends the drive nothing.
    pub fn driver_record(n: u32) -> Option<DriverRecord> {
        let drive = open(n).ok()?;
        Some(super::record_from(&drive.driver, drive.filters().as_ref()))
    }

    /// Whether the USB adapter of this disk was slow or silent, so that it is left alone for now.
    pub fn adapter_silent(n: u32) -> bool {
        open(n).is_ok_and(|drive| drive_routes::bridge::is_silent(&drive.driver))
    }

    /// One question to a disk that the crate does not send itself, under the same rule: a USB adapter that was slow or
    /// silent is not asked, and one that is slow now is asked nothing after it.
    pub fn adapter_paced<T>(n: u32, send: impl FnOnce() -> Option<T>) -> Option<T> {
        let drive = open(n).ok()?;
        drive_routes::bridge::paced(&drive.driver, || send().ok_or(drive_routes::Failure::Refused)).ok()
    }

    /// A question to a USB disk that another program carries: in the adapter's turn, and `limit` without an answer
    /// leaves the adapter alone. None when it is left alone already or the disk cannot be opened.
    pub fn adapter_outside<T>(n: u32, limit: std::time::Duration, ask: impl FnOnce() -> T) -> Option<T> {
        let drive = open(n).ok()?;
        drive_routes::bridge::outside(&drive.driver, limit, ask)
    }

    /// Whether another program's question to the disk's USB adapter is out, so that nothing else can be asked for now.
    pub fn adapter_busy(n: u32) -> bool {
        open(n).is_ok_and(|drive| drive_routes::bridge::is_busy(&drive.driver))
    }

    /// The USB adapter of a disk as it is plugged in now; empty for a disk without one. Sends the drive nothing.
    pub fn plugged_of(n: u32) -> String {
        open(n).map(|drive| drive.driver.plugged).unwrap_or_default()
    }

    /// Temperature and power-on hours of a SATA drive from its own SMART data.
    pub fn sata_health(n: u32) -> Option<(f64, f64)> {
        let mut drive = open(n).ok()?;
        let (route, sector) = drive.ata(AtaRead::SmartData).ok()?;
        learn(n, &drive, Some(route), None);
        let rows = ata::attributes(&sector)?;
        let temperature = f64::from(ata::temperature(&rows)?);
        Some((temperature, ata::hours(&rows).unwrap_or(0) as f64))
    }
}
#[cfg(windows)]
pub use win::{forget_senders, usb_paced, usb_sender, adapter_busy, adapter_outside, adapter_paced, adapter_silent, plugged_of, driver_of, driver_record, keep_drivers, learn_route, nsid_of, plain_query_works, read, sata_health};
#[cfg(all(windows, any(feature = "gui", test)))]
pub(crate) use win::open;

/// The PCIe link sysfs lists for an NVMe disk: speed and width now, then at most. Text as the kernel writes it.
#[cfg(target_os = "linux")]
pub fn linux_pcie_files(name: &str) -> Option<[String; 4]> {
    pcie_files_in(std::path::Path::new("/sys"), name)
}

/// The same under `sys`. It starts at the controller that answers for the disk, so a multipath disk, whose own folder
/// is the subsystem's, is followed to its first controller.
#[cfg(any(target_os = "linux", test))]
fn pcie_files_in(sys: &std::path::Path, name: &str) -> Option<[String; 4]> {
    let controller = crate::manifest::linux_admin_controller(sys, name)?;
    let devices = std::fs::canonicalize(sys.join("devices")).ok()?;
    let class = sys.join("class/nvme").join(controller);
    // The controller's entry is a link into the device tree.
    let mut folder = std::fs::canonicalize(class.join("device")).or_else(|_| std::fs::canonicalize(&class)).ok();
    while let Some(at) = folder {
        let text = |file: &str| std::fs::read_to_string(at.join(file)).unwrap_or_default();
        if at.join("current_link_speed").is_file() {
            return Some([text("current_link_speed"), text("current_link_width"), text("max_link_speed"), text("max_link_width")]);
        }
        folder = at.parent().filter(|up| up.starts_with(&devices)).map(std::path::Path::to_path_buf);
    }
    None
}

/// The bus, link and driver of a Linux disk, from sysfs. Sends the drive nothing. Looked up once while the same disk
/// stays under the name.
#[cfg(target_os = "linux")]
pub fn linux_disk(name: &str) -> (String, String, Option<DriverInfo>) {
    type Seen = std::collections::BTreeMap<String, (String, (String, String, Option<DriverInfo>))>;
    static SEEN: parking_lot::Mutex<Seen> = parking_lot::Mutex::new(Seen::new());
    let block = std::path::Path::new("/sys/block").join(name);
    let text = |file: &str| std::fs::read_to_string(block.join(file)).unwrap_or_default();
    // A USB disk that is plugged in again gets a new SCSI host number in this path.
    let device = std::fs::canonicalize(block.join("device")).unwrap_or_default();
    let key = format!("{}|{}|{}|{}|{}", device.display(), text("dev"), text("size"), text("device/model"), text("device/serial"));
    if let Some(kept) = SEEN.lock().get(name).filter(|kept| kept.0 == key) {
        return kept.1.clone();
    }
    let found = read_linux_disk(name);
    SEEN.lock().insert(name.to_string(), (key, found.clone()));
    found
}

#[cfg(target_os = "linux")]
fn read_linux_disk(name: &str) -> (String, String, Option<DriverInfo>) {
    let Ok(drive) = drive_routes::Drive::open(&format!("/dev/{name}")) else { return ("Linux block".into(), String::new(), None) };
    let bus = match drive.listed.bus {
        17 => "NVMe",
        7 => "USB",
        11 if name.starts_with("sd") => "SATA/SAS",
        _ => "Linux block",
    };
    let mut link = String::new();
    if bus == "NVMe" {
        if let Some([speed, width, max_speed, max_width]) = linux_pcie_files(name) {
            link = link_label(&speed, &width, &max_speed, &max_width);
        }
    }
    let mut info = DriverInfo::new(&drive.driver);
    // Linux gives every NVMe drive its own controller, also behind Intel VMD.
    info.hides_drive = false;
    if bus == "NVMe" {
        info.route = Some(drive_routes::Route::LinuxNvme.name().to_string());
    }
    (bus.into(), link, Some(info))
}

/// The driver and layers of `/dev/<name>` for a run record. Sends the drive nothing.
#[cfg(target_os = "linux")]
pub fn driver_record(name: &str) -> Option<DriverRecord> {
    let drive = drive_routes::Drive::open(&format!("/dev/{name}")).ok()?;
    Some(record_from(&drive.driver, drive.filters().as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_carried_by_the_caller_follows_the_adapter_rule() {
        use drive_routes::{bridge, Driver, Failure};
        let adapter = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up adapter for a carried read".into(), ..Default::default() };
        assert_eq!(through(None, |_| panic!("looked"), || Some(1)), Some(1));
        assert_eq!(through(Some(&adapter), |_| true, || Some(2)), Some(2));
        assert_eq!(through(Some(&adapter), |_| false, || -> Option<u8> { panic!("sent") }), None);
        // A slow answer is used; nothing goes out after it.
        assert_eq!(through(Some(&adapter), |_| true, || { std::thread::sleep(bridge::SLOW); Some(3) }), Some(3));
        assert_eq!(through(Some(&adapter), |_| true, || -> Option<u8> { panic!("sent") }), None);
        assert_eq!(bridge::paced(&adapter, || Ok(())), Err(Failure::Silent));
    }

    #[test]
    fn a_disk_that_took_over_a_number_is_looked_at_again() {
        let kept = Default::default();
        let internal = drive_routes::Driver { disk_plugged: "made-up internal disk".into(), ..Default::default() };
        let external = drive_routes::Driver { usb: Some((0x0BDA, 0x9210)), disk_plugged: "made-up external disk".into(), ..Default::default() };
        assert_eq!(kept_sender(&kept, 1, |_| panic!("nothing is kept yet"), || Ok(internal.clone())), Ok(None));
        assert_eq!(kept_sender(&kept, 1, |_| true, || panic!("the same disk is not looked at twice")), Ok(None));
        // The internal disk left and a USB disk has its number.
        assert_eq!(kept_sender(&kept, 1, |was| *was != internal, || Ok(external.clone())), Ok(Some(external.clone())));
        assert_eq!(kept_sender(&kept, 1, |_| true, || panic!("kept")), Ok(Some(external)));
    }

    #[test]
    fn a_failed_look_up_is_told_and_not_kept() {
        let kept = Default::default();
        let why = drive_routes::Refusal::UnknownAttachment.to_string();
        assert_eq!(kept_sender(&kept, 2, |_| true, || Err(why.clone())), Err(why));
        let found = drive_routes::Driver { disk_plugged: "made-up disk".into(), ..Default::default() };
        let mut looked = false;
        assert_eq!(kept_sender(&kept, 2, |_| true, || { looked = true; Ok(found) }), Ok(None));
        assert!(looked, "the failure was not kept as an answer");
    }

    #[cfg(windows)]
    #[test]
    fn nothing_is_sent_to_a_disk_that_cannot_be_looked_at() {
        // Unit tests open no drive, so the look-up fails.
        assert_eq!(usb_paced(9999, || -> Option<u8> { panic!("sent") }), None);
    }

    #[test]
    fn a_disk_plugged_in_again_is_not_taken_for_the_one_that_left() {
        assert_ne!(who_of("m", "s", "USB\\x 01"), who_of("m", "s", "USB\\x 02"));
        assert_ne!(listing_key("m", "s", "USB", 1, "USB\\x 01"), listing_key("m", "s", "USB", 1, "USB\\x 02"));
        assert_eq!(listing_key("m", "s", "NVMe", 1, ""), listing_key("m", "s", "NVMe", 1, ""));
    }

    #[test]
    fn a_multipath_disk_finds_the_link_of_its_controller() {
        let sys = std::env::current_exe().unwrap().parent().unwrap().join(format!("made-up-sys-{}", std::process::id()));
        let port = sys.join("devices/pci0000/port01");
        let controller = port.join("nvme/nvme1");
        let head = sys.join("devices/virtual/nvme-subsystem/nvme-subsys0");
        for folder in [&controller, &head.join("nvme0n1"), &head.join("nvme1"), &sys.join("class/nvme/nvme1/device")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        // A made-up tree has no links, so the class entry holds the link files itself.
        for (file, text) in [("current_link_speed", "16.0 GT/s PCIe"), ("current_link_width", "4"), ("max_link_speed", "16.0 GT/s PCIe"), ("max_link_width", "4")] {
            std::fs::write(sys.join("class/nvme/nvme1/device").join(file), text).unwrap();
        }
        let found = pcie_files_in(&sys, "nvme0n1");
        assert_eq!(found.map(|[speed, width, ..]| link_label(&speed, &width, "", "")), Some("PCIe 4.0 ×4".to_string()));
        assert_eq!(pcie_files_in(&sys, "sda"), None);
        std::fs::remove_dir_all(&sys).unwrap();
    }

    fn behind(service: &str) -> DriverInfo {
        DriverInfo { service: service.into(), hides_drive: true, ..Default::default() }
    }

    #[test]
    fn an_nvme_drive_behind_vmd_is_not_called_sata_and_gets_no_link_of_the_controller() {
        let rst = behind("iaStorVD");
        assert_eq!(labels_behind_driver("NVMe", &rst, "SATA", "AHCI/RAID (iaStorVD)"), (String::new(), "NVMe (iaStorVD)".into()));
        assert_eq!(labels_behind_driver("NVMe", &behind("rcbottom"), "PCIe 4.0 ×16", "rcbottom"), (String::new(), "NVMe (rcbottom)".into()));
        // A SATA drive on the same driver keeps its label.
        assert_eq!(labels_behind_driver("SATA", &rst, "SATA", "AHCI/RAID (iaStorVD)"), ("SATA".into(), "AHCI/RAID (iaStorVD)".into()));
        // Microsoft's driver hides nothing.
        let own = DriverInfo { service: "stornvme".into(), ..Default::default() };
        assert_eq!(labels_behind_driver("NVMe", &own, "PCIe 3.0 ×4", "NVMe (stornvme)"), ("PCIe 3.0 ×4".into(), "NVMe (stornvme)".into()));
    }

    #[test]
    fn a_linux_link_reads_like_the_windows_one() {
        assert_eq!(link_label("8.0 GT/s PCIe\n", "4\n", "8.0 GT/s PCIe\n", "4\n"), "PCIe 3.0 ×4");
        assert_eq!(link_label("8.0 GT/s PCIe", "4", "16.0 GT/s PCIe", "4"), "PCIe 3.0 ×4 (max 4.0 ×4)");
        assert_eq!(link_label("Unknown", "0", "16.0 GT/s PCIe", "4"), "");
        assert_eq!(link_label("", "", "", ""), "");
    }

    fn driver(service: &str, version: &str, disk: &str, disk_version: &str) -> drive_routes::Driver {
        let disk = drive_routes::stack::DiskDriver { service: disk.into(), version: disk_version.into(), ..Default::default() };
        drive_routes::Driver { service: service.into(), version: version.into(), disk, ..Default::default() }
    }

    fn filter(service: &str, description: &str, version: &str) -> drive_routes::stack::Filter {
        drive_routes::stack::Filter { service: service.into(), description: description.into(), version: version.into(), ..Default::default() }
    }

    #[test]
    fn a_run_record_names_both_drivers_with_versions_and_every_filter() {
        let filters = drive_routes::stack::Filters { disk: vec![filter("partmgr", "Partition driver", "10.0.26100.1")], volumes: vec![filter("dm-crypt", "encryption", ""), filter("fvevol", "", "10.0.26100.2")] };
        let record = record_from(&driver("stornvme", "10.0.26100.3", "disk", "10.0.26100.4"), Some(&filters));
        assert_eq!(record.version.as_deref(), Some("stornvme 10.0.26100.3; disk.sys 10.0.26100.4"));
        assert_eq!(record.filters.as_deref(), Some("disk: partmgr 10.0.26100.1; volumes: dm-crypt (encryption), fvevol 10.0.26100.2"));
        assert!(record.driver.is_some());
        // Linux's NVMe driver serves the controller and the disk, so it is named once.
        let own = record_from(&driver("nvme", "kernel 6.8.0", "nvme", "kernel 6.8.0"), Some(&drive_routes::stack::Filters::default()));
        assert_eq!((own.version.as_deref(), own.filters.as_deref()), (Some("nvme kernel 6.8.0"), Some("disk: none; volumes: none")));
        // Nothing told is not the same as nothing there.
        assert_eq!(record_from(&driver("", "", "", ""), None), DriverRecord::default());
    }

    #[test]
    fn a_usb_adapter_is_not_said_to_hide_a_pcie_link() {
        let mut behind_adapter = driver("UASPStor", "1", "disk", "1");
        (behind_adapter.hides_drive, behind_adapter.usb) = (true, Some((0x0BDA, 0x9210)));
        assert!(!DriverInfo::new(&behind_adapter).hides_drive);
        behind_adapter.usb = None;
        let info = DriverInfo::new(&behind_adapter);
        assert!(info.hides_drive && info.disk_service == "disk" && info.disk_version == "1" && !info.short.is_empty() && !info.path.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn unit_tests_never_reach_a_drive() {
        assert!(read(0, drive_routes::Command::IdentifyController).is_err());
        assert!(driver_of(0, "made up").is_none());
        assert!(driver_record(0).is_none());
        assert!(!plain_query_works(0));
    }

    /// The Intel driver's answer to Windows' own query is the namespace page. It must not pass as the controller.
    #[test]
    fn the_wrong_page_is_refused_and_the_real_one_decodes() {
        let wrong = include_bytes!("../drive-routes/fixtures/980pro-query-identify.bin");
        assert!(!drive_routes::pages::is_controller(wrong));
        for (page, model) in [
            (&include_bytes!("../drive-routes/fixtures/980pro-identify.bin")[..], "Samsung SSD 980 PRO 2TB"),
            (&include_bytes!("../drive-routes/fixtures/m9p-identify.bin")[..], "PLEXTOR PX-1TM9PGN +"),
        ] {
            assert!(drive_routes::pages::is_controller(page));
            let id = crate::probe::identify::parse_identify_controller(page).unwrap();
            assert_eq!(id.model.trim(), model);
        }
        assert_eq!(drive_routes::pages::plain_model("NVMe Samsung SSD 980 PRO 2TB", None), "Samsung SSD 980 PRO 2TB");
    }
}

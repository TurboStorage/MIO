//! Linux: the kernel's NVMe driver passes admin reads itself, also behind VMD. USB bridges take the same SCSI commands as
//! on Windows, through SG_IO.
use crate::bridge::{self, Bridge, Full, Layout, Version};
use crate::stack::{Filter, Filters};
use crate::cable::{self, Cable};
use crate::frames::{self, AtaRead, Command, Reply, Wrapping};
use crate::pages::Listed;
use crate::{find_route, nvme_routes, Driver, Failure, Found, Refusal, Route, Transport};
use std::cell::OnceCell;
use std::ffi::{c_int, c_ulong, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

const NVME_ADMIN: c_ulong = 0xC048_4E41;
const SG_IO: c_ulong = 0x2285;
const USB_CONTROL: c_ulong = 0xC018_5500;
/// DID_TIME_OUT, include/scsi/scsi_status.h.
const HOST_TIMED_OUT: u16 = 3;

/// struct nvme_passthru_cmd, linux/nvme_ioctl.h.
#[repr(C)]
#[derive(Default)]
struct Admin {
    opcode: u8,
    flags: u8,
    reserved: u16,
    nsid: u32,
    cdw2: u32,
    cdw3: u32,
    metadata: u64,
    address: u64,
    metadata_length: u32,
    length: u32,
    cdw10: u32,
    rest: [u32; 5],
    timeout_ms: u32,
    result: u32,
}

/// struct usbdevfs_ctrltransfer, linux/usbdevice_fs.h.
#[repr(C)]
struct UsbControl {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    timeout_ms: u32,
    data: *mut c_void,
}

/// struct sg_io_hdr, scsi/sg.h.
#[repr(C)]
struct SgHeader {
    interface: c_int,
    direction: c_int,
    cdb_length: u8,
    sense_length: u8,
    iovec_count: u16,
    transfer: u32,
    data: *mut c_void,
    cdb: *const u8,
    sense: *mut u8,
    timeout_ms: u32,
    flags: u32,
    pack_id: c_int,
    user: *mut c_void,
    status: u8,
    masked: u8,
    message: u8,
    sense_written: u8,
    host: u16,
    driver: u16,
    residual: c_int,
    duration: u32,
    info: u32,
}

fn failure() -> Failure {
    match std::io::Error::last_os_error().raw_os_error() {
        Some(1 | 13) => Failure::Denied,
        _ => Failure::Refused,
    }
}

/// How much of a transfer of `asked` bytes took place, from SG_IO's residual. A residual that cannot be is not used.
fn transferred(asked: usize, residual: c_int) -> usize {
    usize::try_from(residual).ok().and_then(|left| asked.checked_sub(left)).unwrap_or(asked)
}

fn scsi(driver: &Driver, file: &File, commands: &[frames::Scsi]) -> Result<Vec<Vec<u8>>, Failure> {
    // One turn for all of them: a read can take several commands.
    let turn = bridge::turn(driver, "")?;
    let mut answers = Vec::new();
    for command in commands {
        let (direction, mut buffer) = match &command.out {
            Some(out) => (-2, out.clone()),
            None if command.length == 0 => (-1, Vec::new()),
            None => (-3, vec![0u8; command.length]),
        };
        let mut sense = [0u8; 32];
        let mut header = SgHeader {
            interface: c_int::from(b'S'),
            direction,
            cdb_length: command.cdb.len() as u8,
            sense_length: 32,
            iovec_count: 0,
            transfer: buffer.len() as u32,
            data: buffer.as_mut_ptr().cast(),
            cdb: command.cdb.as_ptr(),
            sense: sense.as_mut_ptr(),
            timeout_ms: 10_000,
            flags: 0,
            pack_id: 0,
            user: std::ptr::null_mut(),
            status: 0,
            masked: 0,
            message: 0,
            sense_written: 0,
            host: 0,
            driver: 0,
            residual: 0,
            duration: 0,
            info: 0,
        };
        turn.send(driver, || {
            // SAFETY: every pointer in the header is valid for its length until the call returns.
            if unsafe { ioctl(file.as_raw_fd(), SG_IO, &mut header) } != 0 {
                return Err(failure());
            }
            if header.status != 0 || header.host != 0 {
                let refused = if header.status == 2 && frames::unknown_command(&sense) { Failure::UnknownCommand } else { Failure::Refused };
                return Err(bridge::after_failure(driver, Duration::ZERO, header.host == HOST_TIMED_OUT, refused));
            }
            Ok(())
        })?;
        let came = transferred(buffer.len(), header.residual);
        // Data the adapter did not take is a command that did not happen.
        if command.out.is_some() && came < buffer.len() {
            return Err(Failure::Refused);
        }
        buffer.truncate(came);
        answers.push(buffer);
    }
    Ok(answers)
}

/// The capability descriptors of a USB device: from the kernel's file, or before Linux 6.9 with the same standard Get
/// Descriptor that Windows sends. It goes to the device's control pipe and leaves the storage driver in place.
fn capabilities(folder: &Path, nodes: &Path) -> std::io::Result<Vec<u8>> {
    if let Ok(known) = std::fs::read(folder.join("bos_descriptors")) {
        return Ok(known);
    }
    let number = |name: &str| text(folder.join(name)).parse::<u16>().map_err(|_| std::io::ErrorKind::NotFound);
    let node = nodes.join(format!("{:03}/{:03}", number("busnum")?, number("devnum")?));
    let device = File::options().read(true).write(true).open(node)?;
    let mut data = vec![0u8; 256];
    let mut ask = UsbControl { request_type: 0x80, request: 6, value: 15 << 8, index: 0, length: data.len() as u16, timeout_ms: 1000, data: data.as_mut_ptr().cast() };
    // SAFETY: `ask` matches the kernel's structure and points at a buffer of the length it names.
    let got = unsafe { ioctl(device.as_raw_fd(), USB_CONTROL, &mut ask) };
    if got < 0 {
        return Err(std::io::Error::last_os_error());
    }
    data.truncate(got as usize);
    Ok(data)
}

/// Whether a USB device has the descriptors of an ASMedia NVMe bridge. None when they could not be read.
fn asmedia_descriptors(folder: &Path, nodes: &Path, disk: &Path) -> Option<Layout> {
    // The file starts with the 18 bytes of the device descriptor.
    let known = std::fs::read(folder.join("descriptors")).ok()?;
    let configuration = known.get(18..)?;
    if !bridge::asmedia_interfaces(configuration) {
        return Some(Layout::Other);
    }
    match capabilities(folder, nodes) {
        Ok(capabilities) => Some(if bridge::asmedia_layout(configuration, &capabilities) { Layout::Asmedia } else { Layout::Other }),
        // Nothing can be sent to the disk without rights either, and naming the chip lets MapIO ask for them.
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied && denied(disk) => Some(Layout::NeedsRights),
        Err(_) => None,
    }
}
fn denied(path: &Path) -> bool {
    File::open(path).is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied)
}

/// What a layer is, never what it is called: those names are chosen by people.
fn layer(sys: &Path, name: &str) -> Filter {
    let folder = sys.join("block").join(name);
    let kind = text(folder.join("dm/uuid"));
    let (service, description) = match kind.split('-').next().unwrap_or_default() {
        "CRYPT" => ("dm-crypt", "encryption"),
        "LVM" => ("dm-linear", "logical volumes (LVM)"),
        "mpath" => ("dm-multipath", "several ways to one disk"),
        "DMRAID" => ("dm-raid", "RAID set up by the mainboard"),
        "VERITY" => ("dm-verity", "checked, read-only data"),
        "INTEGRITY" => ("dm-integrity", "checksums"),
        _ if folder.join("dm").is_dir() => ("device mapper", "a layer of another kind"),
        _ if folder.join("md").is_dir() => ("md", "software RAID"),
        _ if name.starts_with("bcache") => ("bcache", "SSD cache"),
        _ => ("a layer", "of a kind MapIO does not know"),
    };
    let description = match text(folder.join("md/level")) { level if level.is_empty() => description.to_string(), level => format!("{description}, {level}") };
    Filter { service: service.into(), description, maker: "Linux kernel".into(), version: String::new() }
}
fn layers(sys: &Path, disk: &str) -> Filters {
    let folder = sys.join("block").join(disk);
    let holders = |folder: &Path| std::fs::read_dir(folder.join("holders")).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();
    let parts = |folder: &Path| std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.join("partition").is_file()).collect::<Vec<_>>();
    // Layers can lie on layers, and on partitions of them. Each is taken once, and no more than 64 of them.
    let climb = |mut waiting: Vec<String>| {
        let (mut seen, mut found) = (Vec::new(), Vec::new());
        while let Some(name) = waiting.pop().filter(|_| seen.len() < 64) {
            if seen.contains(&name) {
                continue;
            }
            let folder = sys.join("block").join(&name);
            waiting.extend(holders(&folder));
            waiting.extend(parts(&folder).iter().flat_map(|part| holders(part)));
            let layer = layer(sys, &name);
            if !found.contains(&layer) {
                found.push(layer);
            }
            seen.push(name);
        }
        found
    };
    Filters { disk: climb(holders(&folder)), volumes: climb(parts(&folder).iter().flat_map(|part| holders(part)).collect()) }
}

struct Send<'a>(&'a Drive);

impl Send<'_> {
    fn full(&self, full: Full) -> Result<Reply, Failure> {
        let chip = bridge::chip(&self.0.driver).ok_or(Failure::Refused)?;
        self.0.bridge.full(chip, full, &|commands| scsi(&self.0.driver, &self.0.block()?, commands))
    }
}

impl Transport for Send<'_> {
    fn send(&mut self, route: Route, command: Command) -> Result<Reply, Failure> {
        let wrapping = match route {
            Route::LinuxNvme => {
                let file = File::open(&self.0.controller).map_err(|error| if error.kind() == std::io::ErrorKind::PermissionDenied { Failure::Denied } else { Failure::Refused })?;
                let entry = command.submission();
                let word = |at: usize| u32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]]);
                let mut data = vec![0u8; command.length()];
                let mut admin = Admin { opcode: entry[0], nsid: word(4), address: data.as_mut_ptr() as u64, length: data.len() as u32, cdw10: word(40), timeout_ms: 10_000, ..Default::default() };
                // SAFETY: `admin` matches the kernel's structure and points at a buffer of the length it names.
                let status = unsafe { ioctl(file.as_raw_fd(), NVME_ADMIN, &mut admin) };
                return match status {
                    0 => Ok(Reply { data, dw0: admin.result }),
                    status if status > 0 => Err(Failure::Drive { kind: (status >> 8 & 7) as u8, code: status as u8 }),
                    _ => Err(failure()),
                };
            }
            route if route.complete_bridge() => return self.full(Full::Nvme(command)),
            Route::RealtekUsb => Wrapping::Realtek,
            Route::AsmediaUsb => Wrapping::Asmedia,
            _ => return Err(Failure::Refused),
        };
        let commands = frames::scsi_commands(wrapping, command).ok_or(Failure::Refused)?;
        let data = scsi(&self.0.driver, &self.0.block()?, &commands)?.pop().ok_or(Failure::Refused)?;
        bridge::whole(data, command.length())
    }
}

/// One block device: /dev/nvme0n1 or /dev/sda.
pub struct Drive {
    path: PathBuf,
    controller: PathBuf,
    pub listed: Listed,
    pub driver: Driver,
    cable: Option<Cable>,
    found: OnceCell<Result<Found, Refusal>>,
    bridge: Bridge,
}

fn text(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_default().trim().to_string()
}
/// What Linux says about a driver's version: the module's own, where it has one, and the kernel's.
fn module_version(sys: &Path, service: &str) -> (String, String) {
    if service.is_empty() {
        return Default::default();
    }
    let module = sys.join("module").join(service.replace('-', "_"));
    let kernel = text(sys.join("../proc/sys/kernel/osrelease"));
    let own = text(module.join("version"));
    let version = [(!own.is_empty()).then(|| format!("module {own}")), (!kernel.is_empty()).then(|| format!("kernel {kernel}"))].into_iter().flatten().collect::<Vec<_>>().join(", ");
    // The kernel marks a module that was not built with it.
    let maker = if text(module.join("taint")).contains('O') { "Not part of the kernel" } else { "Linux kernel" };
    (version, maker.into())
}
/// Whether the USB adapter is still the one that was looked at, and was not pulled out since. `device` is where the kernel
/// lists the disk now. Always true for a drive without one.
fn still_plugged(driver: &Driver, device: &Path) -> bool {
    driver.usb.is_none() || driver.plugged.rsplit_once(' ').is_some_and(|(folder, number)| {
        !number.is_empty() && text(Path::new(folder).join("devnum")) == number && std::fs::canonicalize(device).is_ok_and(|device| device.starts_with(folder))
    })
}
fn hex(path: PathBuf) -> Option<u16> {
    u16::from_str_radix(text(path).trim_start_matches("0x"), 16).ok()
}

impl Drive {
    pub fn open(path: &str) -> Result<Self, Refusal> {
        Self::open_in(path, Path::new("/sys"))
    }

    fn open_in(path: &str, sys: &Path) -> Result<Self, Refusal> {
        let name = path.strip_prefix("/dev/").filter(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric())).ok_or(Refusal::NoDisk)?;
        let mut device = std::fs::canonicalize(sys.join("block").join(name).join("device")).map_err(|_| Refusal::NoDisk)?;
        let nvme = name.starts_with("nvme");
        // A drive that can have several controllers is listed under its subsystem. Its first controller stands for it.
        if device.file_name().is_some_and(|name| name.to_string_lossy().starts_with("nvme-subsys")) {
            let mut controllers: Vec<PathBuf> = std::fs::read_dir(&device).into_iter().flatten().flatten().map(|entry| entry.path())
                .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().strip_prefix("nvme").is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())))).collect();
            controllers.sort();
            device = controllers.first().and_then(|path| std::fs::canonicalize(path).ok()).ok_or(Refusal::NoDisk)?;
        }
        let mut driver = Driver { service: if nvme { "nvme".into() } else { String::new() }, ..Default::default() };
        let bound = |folder: &Path| std::fs::read_link(folder.join("driver")).ok().and_then(|to| to.file_name().map(|name| name.to_string_lossy().into_owned())).unwrap_or_default();
        let mut cable = None;
        for folder in device.ancestors() {
            driver.behind_vmd |= nvme && bound(folder) == "vmd";
            // The storage driver holds one interface of a USB device. Further up are the drivers of the device and of the port.
            if driver.service.is_empty() && folder.join("bInterfaceClass").is_file() {
                driver.service = bound(folder);
            }
            if driver.usb.is_none() {
                driver.usb = hex(folder.join("idVendor")).zip(hex(folder.join("idProduct")));
                driver.usb_revision = hex(folder.join("bcdDevice"));
                // The kernel gives a device a new number each time it is plugged in.
                driver.plugged = format!("{} {}", folder.display(), text(folder.join("devnum")));
                if driver.usb.is_some() {
                    cable = Some(Cable::Usb { rate: cable::usb_from_files(&text(folder.join("speed")), &text(folder.join("rx_lanes"))) });
                }
                if driver.usb.is_some() && !bridge::listed(&driver) {
                    driver.asmedia_layout = bridge::asmedia_once(&driver, || asmedia_descriptors(folder, Path::new("/dev/bus/usb"), Path::new(path)));
                }
            }
            if folder.join("class").is_file() && folder.join("vendor").is_file() {
                if driver.pci.is_some() {
                    // Above the drive's own controller only a cable is of interest.
                    driver.thunderbolt |= hex(folder.join("vendor")).zip(hex(folder.join("device"))).is_some_and(crate::thunderbolt_bridge);
                    continue;
                }
                driver.pci = hex(folder.join("vendor")).zip(hex(folder.join("device")));
                driver.board = hex(folder.join("subsystem_vendor")).zip(hex(folder.join("subsystem_device")));
                if driver.service.is_empty() && driver.usb.is_none() {
                    driver.service = bound(folder);
                }
                if driver.usb.is_some() {
                    break;
                }
            }
        }
        // The PCI device above a USB drive is the PC's USB controller, not the drive's.
        driver.hides_drive = driver.usb.is_some();
        if driver.thunderbolt && driver.usb.is_none() {
            cable = Some(cable::thunderbolt_from_files(&sys.join("bus/thunderbolt/devices")));
        }
        (driver.version, driver.maker) = module_version(sys, &driver.service);
        // The NVMe driver serves the controller and its disks. Every other disk has one of its own on top.
        driver.disk.service = if nvme { "nvme".into() } else { bound(&device) };
        (driver.disk.version, driver.disk.maker) = module_version(sys, &driver.disk.service);
        let listed = Listed {
            model: text(device.join("model")),
            serial: text(device.join("serial")),
            firmware: text(device.join(if nvme { "firmware_rev" } else { "rev" })),
            bus: if nvme { 17 } else if driver.usb.is_some() { 7 } else { 11 },
        };
        let controller = Path::new("/dev").join(device.file_name().unwrap_or_default());
        Ok(Self { path: PathBuf::from(path), controller, listed, driver, cable, found: OnceCell::new(), bridge: Bridge::default() })
    }

    /// The layers Linux put on the disk and on its partitions, such as encryption, volume groups and RAID.
    pub fn filters(&self) -> Option<Filters> {
        self.path.file_name().map(|name| layers(Path::new("/sys"), &name.to_string_lossy()))
    }

    /// The cable to an external drive, from the kernel's files.
    pub fn cable(&self) -> Option<Cable> {
        self.cable.clone()
    }

    fn block(&self) -> Result<File, Failure> {
        let file = File::open(&self.path).map_err(|error| if error.kind() == std::io::ErrorKind::PermissionDenied { Failure::Denied } else { Failure::Refused })?;
        // Checked with the disk open: another adapter in its place never gets what was meant for this one.
        let name = self.path.file_name().unwrap_or_default();
        if still_plugged(&self.driver, &Path::new("/sys/block").join(name).join("device")) { Ok(file) } else { Err(Failure::Refused) }
    }

    pub fn found(&self) -> Result<Found, Refusal> {
        let routes = if self.listed.bus == 17 { vec![Route::LinuxNvme] } else if self.driver.usb.is_some() { nvme_routes(&self.driver) } else { Vec::new() };
        if let Some(known) = self.found.get() {
            return known.clone();
        }
        let result = find_route(&routes, &self.listed, &self.driver, &mut Send(self));
        // A busy or silent adapter says nothing about the route: it is asked again the next time.
        if matches!(result, Err(Refusal::AdapterBusy | Refusal::AdapterSilent)) {
            return result;
        }
        self.found.get_or_init(|| result).clone()
    }

    /// Which namespace of the drive this disk is; 1 when nothing says otherwise.
    pub fn nsid(&self) -> u32 {
        self.found().ok().and_then(|found| found.nsid).unwrap_or(1)
    }

    /// The firmware version of the USB bridge, where its maker has a read for it.
    pub fn bridge_version(&self) -> Option<Version> {
        self.bridge.version(bridge::chip(&self.driver)?, &|commands| scsi(&self.driver, &self.block()?, commands)).ok()
    }

    /// One read as a complete command through the USB bridge.
    pub fn full(&self, full: Full) -> Result<Reply, Refusal> {
        if !self.found()?.route.complete_bridge() {
            return Err(Failure::Refused.refusal(&self.driver));
        }
        Send(self).full(full).map_err(|failure| failure.refusal(&self.driver))
    }

    pub fn read(&self, command: Command) -> Result<(Route, Reply), Refusal> {
        let route = self.found()?.route;
        Send(self).send(route, command).map(|reply| (route, reply)).map_err(|failure| failure.refusal(&self.driver))
    }

    pub fn ata(&self, read: AtaRead) -> Result<(Route, Vec<u8>), Refusal> {
        let driver = self.driver.plain_name();
        let good = |sector: &Vec<u8>| match read {
            AtaRead::Identify => crate::ata::identity(sector).is_some(),
            AtaRead::SmartData => crate::ata::attributes(sector).is_some(),
        };
        match self.block().and_then(|file| scsi(&self.driver, &file, &[frames::sat_command(read)])).map(|mut answers| answers.pop().unwrap_or_default()) {
            Ok(sector) if good(&sector) => Ok((Route::ScsiToAta, sector)),
            Err(Failure::Denied) => Err(Refusal::NeedsAdministrator { driver }),
            Err(Failure::Silent) => Err(Refusal::AdapterSilent),
            _ => Err(Refusal::DriverRefuses { driver }),
        }
    }
}

#[cfg(test)]
mod short_transfers {
    #[test]
    fn what_did_not_come_is_not_counted() {
        let came = |residual| super::transferred(512, residual);
        assert_eq!((came(0), came(512), came(12), came(513), came(-1)), (512, 0, 500, 512, 512));
    }
}

#[cfg(test)]
mod silence {
    use super::*;

    #[test]
    fn a_silent_adapter_is_sent_nothing() {
        let driver = Driver { usb: Some((0x0BDA, 0x9210)), plugged: "made-up silent adapter".into(), ..Default::default() };
        // This file takes no SCSI command, so sending one would be a refusal.
        let file = File::open("/dev/null").unwrap();
        assert_eq!(scsi(&driver, &file, &[bridge::version_command()]), Err(Failure::Refused));
        bridge::after_failure(&driver, std::time::Duration::ZERO, true, Failure::Refused);
        assert_eq!(scsi(&driver, &file, &[bridge::version_command()]), Err(Failure::Silent));
    }
}

#[cfg(test)]
mod layers_on_a_disk {
    use super::*;

    #[test]
    fn an_adapter_that_was_pulled_out_is_noticed() {
        let base = std::env::temp_dir().join(format!("mapio-plug-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let port = base.join("usb2/2-1");
        std::fs::create_dir_all(port.join("host0")).unwrap();
        std::fs::create_dir_all(base.join("usb2/2-2/host0")).unwrap();
        std::fs::write(port.join("devnum"), "7\n").unwrap();
        let port = std::fs::canonicalize(port).unwrap();
        let driver = Driver { usb: Some((0x0BDA, 0x9210)), plugged: format!("{} 7", port.display()), ..Default::default() };
        assert!(still_plugged(&driver, &port.join("host0")) && still_plugged(&Driver::default(), Path::new("/none")));
        assert!(!still_plugged(&driver, &base.join("usb2/2-2/host0")), "the disk's name went to another port");
        std::fs::write(port.join("devnum"), "8\n").unwrap();
        assert!(!still_plugged(&driver, &port.join("host0")), "plugged in again");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn they_are_named_by_kind_only() {
        let sys = std::env::temp_dir().join(format!("mapio-layers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sys);
        let folder = |path: &str| std::fs::create_dir_all(sys.join(path)).unwrap();
        for path in ["block/sdq/sdq1/holders/dm-0", "block/sdq/sdq2/holders/md0", "block/sdq/holders", "block/dm-0/holders/dm-1", "block/dm-0/dm", "block/dm-1/dm", "block/md0/md", "block/md0/md0p1/holders/dm-2", "block/dm-2/dm"] {
            folder(path);
        }
        for (path, value) in [("block/sdq/sdq1/partition", "1"), ("block/sdq/sdq2/partition", "2"), ("block/dm-0/dm/uuid", "CRYPT-LUKS2-0123-anns-disk"), ("block/dm-1/dm/uuid", "LVM-abc"), ("block/md0/md/level", "raid1"), ("block/md0/md0p1/partition", "1"), ("block/dm-2/dm/uuid", "mpath-abc")] {
            std::fs::write(sys.join(path), value).unwrap();
        }
        let found = layers(&sys, "sdq");
        let mut words: Vec<_> = found.volumes.iter().map(|layer| format!("{}: {}", layer.service, layer.description)).collect();
        words.sort();
        assert_eq!(words, ["dm-crypt: encryption", "dm-linear: logical volumes (LVM)", "dm-multipath: several ways to one disk", "md: software RAID, raid1"]);
        assert!(found.disk.is_empty() && !format!("{found:?}").contains("ann"));
        std::fs::remove_dir_all(&sys).unwrap();
    }
}

#[cfg(test)]
mod folders {
    use super::*;
    use crate::cable::Rate;

    #[test]
    fn a_usb_drive_is_not_taken_for_the_port_it_is_in() {
        let sys = std::env::temp_dir().join(format!("mapio-sys-{}", std::process::id()));
        let port = sys.join("devices/pci0000:00/0000:00:14.0");
        let interface = port.join("usb2/2-1/2-1:1.0");
        let disk = interface.join("host6/target6:0:0/6:0:0:0");
        let write = |at: PathBuf, value: &str| std::fs::write(at, value).unwrap();
        std::fs::create_dir_all(&disk).unwrap();
        std::fs::create_dir_all(sys.join("block/sdq")).unwrap();
        for name in ["usb-storage", "usb", "xhci_hcd"] {
            std::fs::create_dir_all(sys.join("bus").join(name)).unwrap();
        }
        let link = |to: PathBuf, at: PathBuf| std::os::unix::fs::symlink(to, at).unwrap();
        link(disk.clone(), sys.join("block/sdq/device"));
        link(sys.join("bus/usb-storage"), interface.join("driver"));
        link(sys.join("bus/usb"), port.join("usb2/2-1/driver"));
        link(sys.join("bus/xhci_hcd"), port.join("driver"));
        write(interface.join("bInterfaceClass"), "08\n");
        for (name, value) in [("idVendor", "0781\n"), ("idProduct", "55a8\n"), ("bcdDevice", "0100\n"), ("devnum", "7\n")] {
            write(port.join("usb2/2-1").join(name), value);
        }
        for (name, value) in [("class", "0x0c0330\n"), ("vendor", "0x8086\n"), ("device", "0x51ed\n"), ("subsystem_vendor", "0x1043\n"), ("subsystem_device", "0x8877\n")] {
            write(port.join(name), value);
        }
        write(disk.join("model"), "Extreme SSD\n");
        write(port.join("usb2/2-1/speed"), "20000\n");
        write(port.join("usb2/2-1/rx_lanes"), "2\n");
        std::fs::create_dir_all(sys.join("bus/sd")).unwrap();
        link(sys.join("bus/sd"), disk.join("driver"));
        std::fs::create_dir_all(sys.join("module/usb_storage")).unwrap();
        write(sys.join("module/usb_storage/version"), "2.5\n");
        let drive = Drive::open_in("/dev/sdq", &sys).unwrap();
        assert_eq!((drive.driver.service.as_str(), drive.driver.usb, drive.driver.hides_drive), ("usb-storage", Some((0x0781, 0x55A8)), true));
        assert_eq!((drive.driver.plain_name().as_str(), drive.listed.bus, drive.listed.model.as_str()), ("Linux's USB storage driver", 7, "Extreme SSD"));
        assert_eq!(drive.cable(), Some(Cable::Usb { rate: Some(Rate { lane_mbps: 10_000, lanes: 2 }) }));
        assert_eq!((drive.driver.disk.service.as_str(), drive.driver.version.as_str(), drive.driver.maker.as_str()), ("sd", "module 2.5", "Linux kernel"));
        assert_eq!(drive.driver.short_path(), "usb-storage, older USB");
        assert!(Route::AsmediaUsb.proven_through(&drive.driver));
        assert!(!Route::AsmediaUsb.proven_through(&Driver { service: "uas".into(), ..drive.driver.clone() }));
        std::fs::remove_dir_all(&sys).unwrap();
    }
}

#[cfg(test)]
mod descriptors {
    use super::*;

    const CONFIGURATION: &[u8] = include_bytes!("../fixtures/asm2364-configuration.bin");
    const CAPABILITIES: &[u8] = include_bytes!("../fixtures/asm2364-capabilities.bin");

    #[test]
    fn the_request_has_the_kernels_layout() {
        assert_eq!(std::mem::size_of::<UsbControl>(), 24);
        assert_eq!((std::mem::offset_of!(UsbControl, value), std::mem::offset_of!(UsbControl, timeout_ms), std::mem::offset_of!(UsbControl, data)), (2, 8, 16));
        // _IOWR('U', 0, struct usbdevfs_ctrltransfer)
        assert_eq!(USB_CONTROL, 3 << 30 | 24 << 16 | (b'U' as c_ulong) << 8);
    }
    #[test]
    fn a_bridge_is_known_with_and_without_the_kernels_file() {
        let folder = std::env::temp_dir().join(format!("mapio-usb-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("nodes/003")).unwrap();
        let ask = || asmedia_descriptors(&folder, &folder.join("nodes"), Path::new("/dev/null"));
        let write = |name: &str, data: &[u8]| std::fs::write(folder.join(name), data).unwrap();
        assert_eq!(ask(), None, "no descriptors at all");
        write("descriptors", &[&[0u8; 18], CONFIGURATION].concat());
        assert_eq!(ask(), None, "an older kernel, and the device is gone");
        write("busnum", b"3\n");
        write("devnum", b"7\n");
        write("nodes/003/007", b"");
        assert_eq!(ask(), None, "a node that takes no USB request is no answer");
        write("bos_descriptors", CAPABILITIES);
        assert_eq!(ask(), Some(Layout::Asmedia));
        write("bos_descriptors", &[0u8; 42]);
        assert_eq!(ask(), Some(Layout::Other));
        write("descriptors", &[1u8; 139]);
        std::fs::remove_file(folder.join("bos_descriptors")).unwrap();
        assert_eq!(ask(), Some(Layout::Other), "another device is not asked for more");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

//! Which drivers serve a drive, in words. Every app that shows them uses these. The names come from the device tree of the
//! drive itself: a driver that is loaded on the computer says nothing about one drive.
use crate::Driver;

/// The driver Windows or Linux put on the disk, above the one on its controller.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiskDriver {
    pub service: String,
    pub version: String,
    pub maker: String,
}

/// A driver or layer between the programs and the drive that is neither the disk's nor the controller's own driver.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub service: String,
    /// What its maker calls it.
    pub description: String,
    pub maker: String,
    pub version: String,
}

/// What sits on a disk, and on the volumes that lie on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filters {
    pub disk: Vec<Filter>,
    pub volumes: Vec<Filter>,
}

impl Filter {
    /// Part of the system itself, not something that was installed later.
    pub fn built_in(&self) -> bool {
        self.maker.starts_with("Microsoft") || self.maker == "Linux kernel"
    }
}

/// The filters among the drivers Windows stacked for one device: all but its own driver, that of the bus below, and ACPI.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn filters_in(stack: &[String], own: &[&str]) -> Vec<String> {
    let name = |object: &String| object.rsplit('\\').next().unwrap_or_default().to_string();
    stack.iter().map(name).filter(|service| !service.is_empty() && !own.iter().chain(&["ACPI", "pci"]).any(|known| known.eq_ignore_ascii_case(service))).collect()
}

/// Where a driver's file is, from the path in its service entry. Without one it is in the usual folder.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn driver_file(service: &str, image: &str, windows: &str) -> String {
    let image = image.trim().trim_matches('"');
    let lower = image.to_ascii_lowercase();
    if image.is_empty() {
        format!(r"{windows}\System32\drivers\{service}.sys")
    } else if let Some(front) = ["\\systemroot\\", "%systemroot%\\"].iter().find(|front| lower.starts_with(**front)) {
        format!(r"{windows}\{}", &image[front.len()..])
    } else if let Some(rest) = image.strip_prefix(r"\??\") {
        rest.to_string()
    } else if lower.starts_with("system32\\") {
        format!(r"{windows}\{image}")
    } else {
        image.to_string()
    }
}

/// The kinds of controller driver MapIO can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    StorNvme,
    StorAhci,
    IntelVroc,
    IntelRst,
    Samsung,
    Amd,
    Uasp,
    UsbStor,
    LinuxNvme,
    LinuxAhci,
    LinuxUas,
    LinuxUsb,
    LinuxSas,
    LinuxMegaraid,
    LinuxVirtual,
    Other,
}

impl Driver {
    fn kind(&self) -> Kind {
        if cfg!(target_os = "linux") {
            let linux = match self.service.as_str() {
                "nvme" => Kind::LinuxNvme,
                "ahci" => Kind::LinuxAhci,
                "uas" => Kind::LinuxUas,
                "usb-storage" => Kind::LinuxUsb,
                "mpt3sas" => Kind::LinuxSas,
                "megaraid_sas" => Kind::LinuxMegaraid,
                service if service.starts_with("virtio") => Kind::LinuxVirtual,
                _ => Kind::Other,
            };
            if !matches!(linux, Kind::Other) {
                return linux;
            }
        }
        let known = [
            ("stornvme", Kind::StorNvme), ("storahci", Kind::StorAhci), ("iaVROC", Kind::IntelVroc), ("iaStor", Kind::IntelRst), ("secnvme", Kind::Samsung), ("rcbottom", Kind::Amd), ("rcraid", Kind::Amd),
            ("amd", Kind::Amd), ("UASPStor", Kind::Uasp), ("USBSTOR", Kind::UsbStor),
        ];
        known.iter().find(|(front, _)| self.is(front)).map_or(Kind::Other, |(_, kind)| *kind)
    }

    /// Windows' newer way to a drive: its own disk driver for NVMe takes the place of disk.sys.
    pub fn native_nvme(&self) -> bool {
        cfg!(windows) && self.disk.service.eq_ignore_ascii_case("nvmedisk")
    }

    /// The controller's driver, for a sentence.
    pub fn plain_name(&self) -> String {
        match self.kind() {
            Kind::StorNvme => "Microsoft's StorNVMe driver",
            Kind::StorAhci => "Microsoft's SATA driver",
            Kind::IntelVroc => "Intel's VROC driver",
            Kind::IntelRst => "Intel's RST driver",
            Kind::Samsung => "Samsung's NVMe driver",
            Kind::Amd => "AMD's storage driver",
            Kind::Uasp | Kind::UsbStor => "Microsoft's USB storage driver",
            Kind::LinuxNvme => "Linux's NVMe driver",
            Kind::LinuxAhci => "Linux's SATA driver",
            Kind::LinuxUas | Kind::LinuxUsb => "Linux's USB storage driver",
            Kind::LinuxSas => "Linux's Broadcom SAS driver",
            Kind::LinuxMegaraid => "Linux's MegaRAID driver",
            Kind::LinuxVirtual => "Linux's driver for virtual disks",
            Kind::Other if self.service.is_empty() => return "The storage driver".into(),
            Kind::Other => return format!("The storage driver {}", self.service),
        }
        .into()
    }

    /// Two or three words for a list of drives.
    pub fn short_path(&self) -> String {
        if self.native_nvme() {
            return "nvmedisk, native NVMe".into();
        }
        let vmd = if self.behind_vmd { " behind VMD" } else { "" };
        match self.kind() {
            Kind::StorNvme => "StorNVMe, classic".into(),
            Kind::StorAhci => "StorAHCI, SATA".into(),
            Kind::IntelVroc => "Intel VROC".into(),
            Kind::IntelRst => "Intel RST".into(),
            Kind::Samsung => "Samsung NVMe".into(),
            Kind::Amd => "AMD storage driver".into(),
            Kind::Uasp => "UASPStor, USB".into(),
            Kind::UsbStor => "USBSTOR, older USB".into(),
            Kind::LinuxUas => "uas, USB".into(),
            Kind::LinuxUsb => "usb-storage, older USB".into(),
            Kind::LinuxAhci => "ahci, SATA".into(),
            Kind::LinuxVirtual => format!("{}, virtual", self.service),
            Kind::Other if self.service.is_empty() => "Driver not known".into(),
            _ => format!("{}{vmd}", self.service),
        }
    }

    /// The way a read or write takes, in one or two sentences.
    pub fn path(&self) -> String {
        if self.native_nvme() {
            return "Native NVMe: nvmedisk.sys sends NVMe commands, with no SCSI in between.".into();
        }
        let classic = self.disk.service.eq_ignore_ascii_case("disk");
        match self.kind() {
            Kind::StorNvme if classic => "Classic: disk.sys sends SCSI commands and StorNVMe turns them into NVMe.",
            Kind::StorNvme => return format!("StorNVMe on the controller, with {} on the disk.", if self.disk.service.is_empty() { "an unnamed driver" } else { &self.disk.service }),
            Kind::StorAhci => "SATA: StorAHCI turns Windows' SCSI commands into ATA.",
            Kind::IntelVroc => "Intel VROC: the driver shows the drive to Windows as a SCSI disk.",
            Kind::IntelRst => "Intel RST: the driver shows the drive to Windows as a SCSI disk.",
            Kind::Samsung => "Samsung's own NVMe driver in place of Microsoft's. It shows the drive to Windows as a SCSI disk.",
            Kind::Amd => "AMD's own storage driver in place of Microsoft's. It shows the drive to Windows as a SCSI disk.",
            Kind::Uasp => "USB with UASP: several SCSI commands at a time.",
            Kind::UsbStor => "USB with the older Bulk-Only protocol: one SCSI command at a time.",
            Kind::LinuxNvme if self.behind_vmd => "NVMe behind Intel VMD: the kernel sends NVMe commands, with no SCSI in between.",
            Kind::LinuxNvme => "NVMe: the kernel sends NVMe commands, with no SCSI in between.",
            Kind::LinuxAhci => "SATA: the kernel turns SCSI commands into ATA.",
            Kind::LinuxUas => "USB with UAS: several SCSI commands at a time.",
            Kind::LinuxUsb => "USB with the older Bulk-Only protocol: one SCSI command at a time.",
            Kind::LinuxSas | Kind::LinuxMegaraid => "Behind a SAS or RAID controller, which shows the drive as a SCSI disk.",
            Kind::LinuxVirtual => "A virtual disk of the machine this Linux runs in.",
            Kind::Other if self.service.is_empty() => return if cfg!(windows) { "Not known: Windows lists no driver for this drive's controller." } else { "Not known: Linux names no driver for this drive's controller." }.into(),
            Kind::Other => return format!("Through the driver {}, which MapIO does not know.", self.service),
        }
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn driver(service: &str, disk: &str) -> Driver {
        Driver { service: service.into(), disk: DiskDriver { service: disk.into(), ..Default::default() }, ..Default::default() }
    }

    #[test]
    fn filters_are_what_is_left_of_the_stack() {
        let stack = |names: &str| names.split(' ').map(|name| format!(r"\Driver\{name}")).collect::<Vec<_>>();
        assert_eq!(filters_in(&stack("partmgr disk EhStorClass stornvme"), &["disk", "stornvme"]), ["partmgr", "EhStorClass"]);
        assert_eq!(filters_in(&stack("volsnap volume iorate fvevol somebackup volmgr"), &["volume", "volmgr"]), ["volsnap", "iorate", "fvevol", "somebackup"]);
        assert_eq!(filters_in(&stack("UASPStor ACPI USBHUB3"), &["uaspstor", "usbhub3"]), Vec::<String>::new());
    }
    #[test]
    fn a_drivers_file_is_found_from_its_entry() {
        let file = |image: &str| driver_file("abc", image, r"C:\Windows");
        assert_eq!(file(""), r"C:\Windows\System32\drivers\abc.sys");
        assert_eq!(file(r"\SystemRoot\System32\drivers\x.sys"), r"C:\Windows\System32\drivers\x.sys");
        assert_eq!(file(r"%SystemRoot%\x.sys"), r"C:\Windows\x.sys");
        assert_eq!(file(r"System32\drivers\x.sys"), r"C:\Windows\System32\drivers\x.sys");
        assert_eq!(file(r"\??\D:\tool\x.sys"), r"D:\tool\x.sys");
    }
    #[cfg(windows)]
    #[test]
    fn the_two_ways_to_an_nvme_drive_are_told_apart() {
        let (classic, native) = (driver("stornvme", "disk"), driver("stornvme", "nvmedisk"));
        assert_eq!((classic.short_path().as_str(), native.short_path().as_str()), ("StorNVMe, classic", "nvmedisk, native NVMe"));
        assert!(classic.path().starts_with("Classic: disk.sys") && native.path().starts_with("Native NVMe: nvmedisk.sys"));
        assert!(native.native_nvme() && !classic.native_nvme());
        assert_eq!(driver("stornvme", "").path(), "StorNVMe on the controller, with an unnamed driver on the disk.");
    }
    #[cfg(windows)]
    #[test]
    fn every_maker_has_its_own_words() {
        for (service, short) in [("storahci", "StorAHCI, SATA"), ("iaStorVD", "Intel RST"), ("iaVROC", "Intel VROC"), ("secnvme", "Samsung NVMe"), ("rcbottom", "AMD storage driver"), ("UASPStor", "UASPStor, USB"), ("USBSTOR", "USBSTOR, older USB"), ("newthing", "newthing"), ("", "Driver not known")] {
            assert_eq!(driver(service, "disk").short_path(), short);
        }
        assert_eq!(driver("newthing", "disk").path(), "Through the driver newthing, which MapIO does not know.");
        assert_eq!(driver("", "disk").path(), "Not known: Windows lists no driver for this drive's controller.");
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn the_kernels_drivers_have_their_own_words() {
        for (service, short) in [("nvme", "nvme"), ("uas", "uas, USB"), ("usb-storage", "usb-storage, older USB"), ("ahci", "ahci, SATA"), ("mpt3sas", "mpt3sas"), ("virtio_blk", "virtio_blk, virtual"), ("", "Driver not known")] {
            assert_eq!(driver(service, "sd").short_path(), short);
        }
        let behind = Driver { behind_vmd: true, ..driver("nvme", "nvme") };
        assert_eq!((behind.short_path().as_str(), behind.path().starts_with("NVMe behind Intel VMD")), ("nvme behind VMD", true));
        assert_eq!(driver("", "sd").path(), "Not known: Linux names no driver for this drive's controller.");
        assert!(!driver("stornvme", "nvmedisk").native_nvme());
    }
}

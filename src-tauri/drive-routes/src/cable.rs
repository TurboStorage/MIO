//! The cable to an external drive as the system knows it. Nothing here is asked of the drive: USB speeds come from the hub
//! the drive is plugged into, Thunderbolt from the kernel or from which chips sit on both ends.
use std::path::Path;

/// The link in use: megabits per second on one lane, and the lanes in each direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    pub lane_mbps: u32,
    pub lanes: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cable {
    Usb { rate: Option<Rate> },
    /// Generations 1 to 5 of the chip in the enclosure and of the one its cable goes to, in a dock or the PC. 4 also stands
    /// for USB4.
    Thunderbolt { device: Option<u8>, port: Option<u8>, rate: Option<Rate>, several: bool },
}

impl Cable {
    /// The name the USB standard gives this link today, or the lower of the two Thunderbolt generations.
    pub fn name(&self) -> String {
        match self {
            Cable::Usb { rate } => match rate.map(|rate| (rate.lane_mbps, rate.lanes)) {
                Some((12, _)) => "USB 1.1",
                Some((480, _)) => "USB 2.0",
                Some((5_000, 1)) => "USB 3.2 Gen 1",
                Some((5_000, 2)) => "USB 3.2 Gen 1x2",
                Some((10_000, 1)) => "USB 3.2 Gen 2",
                Some((10_000, 2)) => "USB 3.2 Gen 2x2",
                _ => "USB",
            }
            .into(),
            Cable::Thunderbolt { device, port, .. } => match (device, port) {
                (Some(device), Some(port)) => generation(*device.min(port)),
                (Some(only), None) | (None, Some(only)) => generation(*only),
                _ => "Thunderbolt".into(),
            },
        }
    }
    pub fn rate(&self) -> Option<Rate> {
        match self {
            Cable::Usb { rate } | Cable::Thunderbolt { rate, .. } => *rate,
        }
    }
}

pub fn generation(number: u8) -> String {
    if number == 4 { "Thunderbolt 4 or USB4".into() } else { format!("Thunderbolt {number}") }
}

/// The two ends of a Thunderbolt cable, from the PCI devices above the drive's own controller, nearest first. A chip shows
/// two bridges. So the first pair is the enclosure and the next is where its cable goes: a dock or the PC. A pair that is not
/// one known chip names no end, and nothing further up stands in for it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn ends(above: &[Option<u8>]) -> (Option<u8>, Option<u8>) {
    let pair = |at: usize| above.get(at).copied().flatten().filter(|chip| above.get(at + 1) == Some(&Some(*chip)));
    (pair(0), pair(0).and(pair(2)))
}

/// The generation of a Thunderbolt chip by the PCI bridge in it, as the Linux Thunderbolt driver sorts them (switch.c). The
/// newer chips are USB4 there; Barlow Ridge with 80 Gb/s is sold as Thunderbolt 5.
pub fn chip_generation(pci: (u16, u16)) -> Option<u8> {
    match pci {
        (0x8086, 0x157E) => Some(2),
        (0x8086, 0x15C0 | 0x15D3 | 0x15DA | 0x15E7 | 0x15EA | 0x15EF) => Some(3),
        (0x8086, 0x1133 | 0x1136 | 0x57A4) => Some(4),
        (0x8086, 0x5786) => Some(5),
        _ => None,
    }
}

/// USB_NODE_CONNECTION_SUPERSPEEDPLUS_INFORMATION, usbioctl.h: port, length, then speed and lane count less one for
/// receiving and for sending. A speed is a mantissa in the upper half and a power of 1,000 bits in bits 4 and 5.
pub fn superspeed_plus(record: &[u8]) -> Option<Rate> {
    let word = |at: usize| Some(u32::from_le_bytes(record.get(at..at + 4)?.try_into().ok()?));
    let one = |at: usize| -> Option<Rate> {
        let speed = word(at)?;
        let lane_mbps = match speed >> 4 & 3 {
            2 => speed >> 16,
            3 => (speed >> 16) * 1000,
            _ => return None,
        };
        let lanes = word(at + 4)?.checked_add(1).filter(|lanes| *lanes <= 4)?;
        (lane_mbps > 0).then_some(Rate { lane_mbps, lanes })
    };
    // A link with another speed each way is no USB cable to a drive.
    one(8).filter(|receive| one(16).as_ref() == Some(receive))
}

/// `speed` and `rx_lanes` of a USB device in Linux's sysfs. The speed there is that of all lanes together.
pub fn usb_from_files(speed: &str, lanes: &str) -> Option<Rate> {
    let (all, lanes) = (speed.trim().parse::<u32>().ok()?, lanes.trim().parse::<u32>().ok().filter(|lanes| (1..=4).contains(lanes)).unwrap_or(1));
    (all > 0).then_some(Rate { lane_mbps: all / lanes, lanes })
}

/// The Thunderbolt devices Linux lists (Documentation/ABI/testing/sysfs-bus-thunderbolt). The kernel does not say which of
/// them a PCI device came through, so several are only used where they agree.
pub fn thunderbolt_from_files(devices: &Path) -> Cable {
    let text = |folder: &Path, name: &str| std::fs::read_to_string(folder.join(name)).unwrap_or_default();
    let mut found: Vec<(Option<u8>, Option<u8>, Option<Rate>)> = Vec::new();
    for entry in std::fs::read_dir(devices).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // "0-0" is the PC, "0-1" a device in its port 1, "0-301" one in port 3 of that device.
        let Some((domain, route)) = name.split_once('-').and_then(|(domain, route)| Some((domain.parse::<u32>().ok()?, u64::from_str_radix(route, 16).ok().filter(|route| *route != 0)?))) else { continue };
        let above = route & !(0xFF << (route.ilog2() / 8 * 8));
        let folder = entry.path();
        // Another PC on the cable has no generation, and an unauthorized device passes on no drive.
        let Ok(device) = text(&folder, "generation").trim().parse::<u8>() else { continue };
        if text(&folder, "authorized").trim() == "0" {
            continue;
        }
        let port = text(&devices.join(format!("{domain}-{above:x}")), "generation").trim().parse::<u8>().ok();
        let gigabits = text(&folder, "rx_speed").split(['.', ' ']).next().and_then(|number| number.parse::<u32>().ok()).filter(|speed| *speed > 0);
        let lanes = text(&folder, "rx_lanes").trim().parse::<u32>().ok().filter(|lanes| (1..=3).contains(lanes));
        found.push((Some(device), port, gigabits.zip(lanes).map(|(speed, lanes)| Rate { lane_mbps: speed * 1000, lanes })));
    }
    let same = found.windows(2).all(|pair| pair[0] == pair[1]);
    match found.first() {
        Some((device, port, rate)) if same => Cable::Thunderbolt { device: *device, port: *port, rate: *rate, several: false },
        first => Cable::Thunderbolt { device: None, port: None, rate: None, several: first.is_some() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Windows' hub said about a Sabrent XTRM in a 10 Gb/s port.
    const RTL9210: [u8; 24] = [4, 0, 0, 0, 24, 0, 0, 0, 0x35, 0x40, 0x0A, 0, 0, 0, 0, 0, 0xB5, 0x40, 0x0A, 0, 0, 0, 0, 0];

    #[test]
    fn the_hubs_record_gives_speed_and_lanes() {
        assert_eq!(superspeed_plus(&RTL9210), Some(Rate { lane_mbps: 10_000, lanes: 1 }));
        let mut two = RTL9210;
        (two[12], two[20]) = (1, 1);
        assert_eq!(superspeed_plus(&two), Some(Rate { lane_mbps: 10_000, lanes: 2 }));
        two[20] = 0;
        assert_eq!(superspeed_plus(&two), None, "each way another number of lanes");
        assert_eq!(superspeed_plus(&RTL9210[..20]), None);
        assert_eq!(superspeed_plus(&[0; 24]), None);
    }
    #[test]
    fn links_have_the_names_of_the_standard() {
        let usb = |lane_mbps, lanes| Cable::Usb { rate: Some(Rate { lane_mbps, lanes }) }.name();
        assert_eq!([usb(480, 1), usb(5_000, 1), usb(10_000, 1), usb(10_000, 2), usb(7, 1)], ["USB 2.0", "USB 3.2 Gen 1", "USB 3.2 Gen 2", "USB 3.2 Gen 2x2", "USB"]);
        assert_eq!(Cable::Usb { rate: None }.name(), "USB");
        let thunderbolt = |device, port| Cable::Thunderbolt { device, port, rate: None, several: false }.name();
        assert_eq!([thunderbolt(Some(3), Some(4)), thunderbolt(Some(4), Some(4)), thunderbolt(None, Some(3)), thunderbolt(None, None)], ["Thunderbolt 3", "Thunderbolt 4 or USB4", "Thunderbolt 3", "Thunderbolt"]);
    }
    #[test]
    fn every_known_thunderbolt_bridge_has_a_generation() {
        for device in 0..=u16::MAX {
            assert_eq!(crate::thunderbolt_bridge((0x8086, device)), chip_generation((0x8086, device)).is_some(), "{device:04X}");
        }
    }
    #[test]
    fn linux_names_the_whole_speed_and_the_lanes() {
        assert_eq!(usb_from_files("20000\n", "2\n"), Some(Rate { lane_mbps: 10_000, lanes: 2 }));
        assert_eq!(usb_from_files("10000\n", "1\n"), Some(Rate { lane_mbps: 10_000, lanes: 1 }));
        assert_eq!(usb_from_files("480\n", ""), Some(Rate { lane_mbps: 480, lanes: 1 }), "kernels before 4.18 have no lanes file");
        assert_eq!(usb_from_files("unknown\n", "1\n"), None);
    }
    #[test]
    fn linux_lists_thunderbolt_devices() {
        let base = std::env::temp_dir().join(format!("mapio-tb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let make = |name: &str, files: &[(&str, &str)]| {
            std::fs::create_dir_all(base.join(name)).unwrap();
            for (file, text) in files {
                std::fs::write(base.join(name).join(file), text).unwrap();
            }
        };
        assert_eq!(ends(&[Some(3), Some(3), Some(4), Some(4), None]), (Some(3), Some(4)));
        assert_eq!(ends(&[Some(3), Some(3), None]), (Some(3), None), "a processor with Thunderbolt built in shows no chip");
        assert_eq!(ends(&[None, None, Some(5), Some(5)]), (None, None), "an unknown enclosure never gets the name of the PC's chip");
        assert_eq!(ends(&[Some(3)]), (None, None));
        let none = Cable::Thunderbolt { device: None, port: None, rate: None, several: false };
        assert_eq!(thunderbolt_from_files(&base), none);
        make("domain0", &[("security", "user\n")]);
        make("0-0", &[("generation", "4\n")]);
        assert_eq!(thunderbolt_from_files(&base), none, "the PC's own end is no device");
        make("0-1", &[("generation", "3\n"), ("authorized", "1\n"), ("rx_speed", "20.0 Gb/s\n"), ("rx_lanes", "2\n")]);
        let drive = Cable::Thunderbolt { device: Some(3), port: Some(4), rate: Some(Rate { lane_mbps: 20_000, lanes: 2 }), several: false };
        assert_eq!(thunderbolt_from_files(&base), drive);
        make("0-3", &[("generation", "3\n"), ("authorized", "0\n"), ("rx_speed", "10.0 Gb/s\n"), ("rx_lanes", "2\n")]);
        make("0-5", &[("device_name", "another PC\n")]);
        assert_eq!(thunderbolt_from_files(&base), drive, "neither passes on a drive");
        make("0-301", &[("generation", "3\n"), ("authorized", "1\n"), ("rx_speed", "10.0 Gb/s\n"), ("rx_lanes", "2\n")]);
        assert_eq!(thunderbolt_from_files(&base), Cable::Thunderbolt { device: None, port: None, rate: None, several: true });
        std::fs::remove_dir_all(base.join("0-1")).unwrap();
        std::fs::write(base.join("0-301/rx_speed"), "20.0 Gb/s\n").unwrap();
        assert_eq!(thunderbolt_from_files(&base), Cable::Thunderbolt { device: Some(3), port: None, rate: Some(Rate { lane_mbps: 20_000, lanes: 2 }), several: false }, "its cable goes to the dock, not to the PC");
        std::fs::remove_dir_all(&base).unwrap();
    }
}

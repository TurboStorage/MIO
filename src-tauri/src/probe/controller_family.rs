//! Controller-family label lookup.
//!
//! This table only supplies a LABEL for a drive (who makes the controller,
//! and where we can state it with confidence, which controller it is). It is
//! never a capability source: do not use it to pick commands, vendor tunnels
//! or timing. Capabilities must come from what the device actually reports.
//!
//! The PCI vendor ID (Identify Controller VID) decides the vendor. The SSVID
//! is the subsystem vendor, which is the brand that sold the drive. When SSVID
//! differs from VID the brand differs from the controller maker (for example a
//! Sabrent drive built on a Phison controller). The SSVID is therefore not used
//! to pick the family; the VID is.

/// Controller maker, as read from the PCI vendor ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Vendor {
    Phison,
    SiliconMotion,
    Samsung,
    WesternDigital,
    Kioxia,
    Micron,
    /// Intel (0x8086) and Solidigm (0x025E).
    IntelSolidigm,
    Realtek,
    Maxio,
    InnoGrit,
    Marvell,
    SKHynix,
    LiteOn,
    Enmotus,
    Unknown,
}

/// Label for one drive: vendor, controller name if stated with confidence,
/// and what decided it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Family {
    pub vendor: Vendor,
    pub controller: Option<String>,
    /// What decided the label, for example "PCI VID 0x1987" or
    /// "firmware prefix EIFM".
    pub basis: std::borrow::Cow<'static, str>,
}

impl Family {
    /// True when the PCI vendor ID is not in the table.
    pub fn is_unknown(&self) -> bool {
        self.vendor == Vendor::Unknown
    }
}

/// PCI vendor ID -> vendor, with the basis text used when only the VID decides.
const VID_TABLE: &[(u16, Vendor, &str)] = &[
    (0x1987, Vendor::Phison, "PCI VID 0x1987"),
    (0x126F, Vendor::SiliconMotion, "PCI VID 0x126F"),
    (0x144D, Vendor::Samsung, "PCI VID 0x144D"),
    (0x15B7, Vendor::WesternDigital, "PCI VID 0x15B7"),
    (0x1B96, Vendor::WesternDigital, "PCI VID 0x1B96"),
    (0x1E0F, Vendor::Kioxia, "PCI VID 0x1E0F"),
    (0x1344, Vendor::Micron, "PCI VID 0x1344"),
    (0x8086, Vendor::IntelSolidigm, "PCI VID 0x8086"),
    (0x025E, Vendor::IntelSolidigm, "PCI VID 0x025E"),
    (0x10EC, Vendor::Realtek, "PCI VID 0x10EC"),
    (0x1E4B, Vendor::Maxio, "PCI VID 0x1E4B"),
    (0x1DBE, Vendor::InnoGrit, "PCI VID 0x1DBE"),
    (0x1B4B, Vendor::Marvell, "PCI VID 0x1B4B"),
    (0x1C5C, Vendor::SKHynix, "PCI VID 0x1C5C"),
    (0x14A4, Vendor::LiteOn, "PCI VID 0x14A4"),
    (0x1C44, Vendor::Enmotus, "PCI VID 0x1C44"),
];

/// Phison firmware prefix -> controller name. Only applied when the VID is Phison.
const PHISON_FW_PREFIXES: &[(&str, &str, &str)] = &[
    ("EIFM", "E18", "firmware prefix EIFM"),
    ("EGFM", "E16", "firmware prefix EGFM"),
    ("ECFM", "E12", "firmware prefix ECFM"),
    // EQFM identifies the E26 controller family.
    ("EQFM", "E26", "firmware prefix EQFM"),
];

/// Look up the controller family for a drive.
///
/// `pci_vid` is the Identify Controller VID. `ssvid` is accepted so callers can
/// pass the full identify data, but it does not change the label (see the
/// module docs). `model` is not used for any rule yet, because no model pattern
/// is stated with enough confidence to label a controller.
///
/// An unknown VID returns `Vendor::Unknown`. Its basis names the hex VID.
/// The unknown-VID basis is an owned string; known rows borrow their static text.
pub fn family(pci_vid: u16, _ssvid: u16, _model: &str, firmware: &str) -> Family {
    let (vendor, vid_basis) = match VID_TABLE.iter().find(|e| e.0 == pci_vid) {
        Some(&(_, vendor, basis)) => (vendor, basis),
        None => {
            return Family {
                vendor: Vendor::Unknown,
                controller: None,
                basis: std::borrow::Cow::Owned(format!("PCI VID 0x{pci_vid:04X} not in table")),
            }
        }
    };

    if vendor == Vendor::Enmotus {
        return Family { vendor, controller: Some("Phison E12S".into()), basis: "PCI VID 0x1C44, Enmotus FuzeDrive".into() };
    }

    if vendor == Vendor::Phison {
        let fw = firmware.trim();
        for &(prefix, controller, basis) in PHISON_FW_PREFIXES {
            if has_prefix_ci(fw, prefix) {
                return Family {
                    vendor,
                    controller: Some(controller.to_string()),
                    basis: basis.into(),
                };
            }
        }
    }

    Family {
        vendor,
        controller: None,
        basis: vid_basis.into(),
    }
}


/// ASCII case-insensitive prefix test that never panics on multi-byte text.
fn has_prefix_ci(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_vid_maps_to_its_vendor() {
        let cases: &[(u16, Vendor)] = &[
            (0x1987, Vendor::Phison),
            (0x126F, Vendor::SiliconMotion),
            (0x144D, Vendor::Samsung),
            (0x15B7, Vendor::WesternDigital),
            (0x1B96, Vendor::WesternDigital),
            (0x1E0F, Vendor::Kioxia),
            (0x1344, Vendor::Micron),
            (0x8086, Vendor::IntelSolidigm),
            (0x025E, Vendor::IntelSolidigm),
            (0x10EC, Vendor::Realtek),
            (0x1E4B, Vendor::Maxio),
            (0x1DBE, Vendor::InnoGrit),
            (0x1B4B, Vendor::Marvell),
            (0x1C5C, Vendor::SKHynix),
            (0x14A4, Vendor::LiteOn),
        ];
        for &(vid, vendor) in cases {
            let f = family(vid, 0, "", "");
            assert_eq!(f.vendor, vendor, "VID {vid:#06x}");
            assert_eq!(f.controller, None, "VID {vid:#06x}");
            assert_eq!(f.basis, format!("PCI VID 0x{vid:04X}"), "VID {vid:#06x}");
            assert!(!f.is_unknown(), "VID {vid:#06x}");
        }
    }

    #[test]
    fn an_enmotus_drive_names_its_phison_controller() {
        let f = family(0x1C44, 0x1C44, "PCIe SSD", "");
        assert_eq!(f.vendor, Vendor::Enmotus);
        assert_eq!(f.controller.as_deref(), Some("Phison E12S"));
        assert!(!f.is_unknown());
    }

    #[test]
    fn e18_from_firmware_prefix() {
        let f = family(0x1987, 0x1987, "", "EIFM31.6");
        assert_eq!(f.vendor, Vendor::Phison);
        assert_eq!(f.controller.as_deref(), Some("E18"));
        assert_eq!(f.basis, "firmware prefix EIFM");
    }

    #[test]
    fn e16_and_e12_from_firmware_prefix() {
        assert_eq!(family(0x1987, 0, "", "EGFM11.0").controller.as_deref(), Some("E16"));
        assert_eq!(family(0x1987, 0, "", "ECFM22.5").controller.as_deref(), Some("E12"));
        assert_eq!(family(0x1987, 0, "", "EQFM22.3").controller.as_deref(), Some("E26"));
    }

    #[test]
    fn firmware_prefix_is_case_insensitive_and_trimmed() {
        let f = family(0x1987, 0, "", "eifm31.6");
        assert_eq!(f.controller.as_deref(), Some("E18"));
        let f = family(0x1987, 0, "", "  Egfm11.0  ");
        assert_eq!(f.controller.as_deref(), Some("E16"));
        assert_eq!(f.basis, "firmware prefix EGFM");
    }

    #[test]
    fn firmware_prefix_only_applies_to_phison() {
        let f = family(0x144D, 0x144D, "", "EIFM31.6");
        assert_eq!(f.vendor, Vendor::Samsung);
        assert_eq!(f.controller, None);
        assert_eq!(f.basis, "PCI VID 0x144D");
    }

    #[test]
    fn unrecognised_phison_firmware_gives_no_controller() {
        assert_eq!(family(0x1987, 0, "", "XYZ1.0").controller, None);
        assert_eq!(family(0x1987, 0, "", "EI").controller, None);
        assert_eq!(family(0x1987, 0, "", "é1").controller, None);
    }

    #[test]
    fn ssvid_differing_from_vid_does_not_change_label() {
        // A Sabrent-branded drive on a Phison controller: SSVID is the brand.
        let f = family(0x1987, 0x1AB6, "", "EIFM31.6");
        assert_eq!(f.vendor, Vendor::Phison);
        assert_eq!(f.controller.as_deref(), Some("E18"));
    }

    #[test]
    fn unknown_vid_is_unknown_and_basis_names_hex() {
        let f = family(0x1234, 0, "", "");
        assert_eq!(f.vendor, Vendor::Unknown);
        assert_eq!(f.controller, None);
        assert!(f.is_unknown());
        assert!(f.basis.contains("0x1234"), "basis was {:?}", f.basis);
    }

    #[test]
    fn empty_strings_give_vid_label_only() {
        let f = family(0x1987, 0, "", "");
        assert_eq!(f.vendor, Vendor::Phison);
        assert_eq!(f.controller, None);
        assert_eq!(f.basis, "PCI VID 0x1987");
    }
}

/// Property-based checks (proptest) for the controller label: any VID and any firmware text never panic, and a label
/// is only given for a known vendor.
#[cfg(test)]
mod fuzz_props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn family_never_panics_and_names_a_controller_only_for_a_known_vendor(
            vid in any::<u16>(),
            ssvid in any::<u16>(),
            model in ".{0,80}",
            firmware in ".{0,80}",
        ) {
            let f = family(vid, ssvid, &model, &firmware);
            if f.controller.is_some() {
                prop_assert!(f.vendor != Vendor::Unknown);
            }
            if f.vendor == Vendor::Unknown {
                prop_assert!(f.basis.contains("not in table"));
            }
        }
    }
}

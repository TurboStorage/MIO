//! Stable identities for reviewed filesystem benchmark targets.
//!
//! Identity discovery is read-only and platform-specific. Validation itself is kept as a
//! small pure function so the same fail-closed check is used by assistant proposals and the
//! benchmark boundary on builds without the GUI feature.

pub(crate) fn identity(target: &str) -> Option<String> {
    #[cfg(any(feature = "gui", all(unix, test)))]
    if crate::local_fixture::enabled() {
        return crate::local_fixture::target_identity(target);
    }

    platform_identity(target)
}

fn platform_identity(target: &str) -> Option<String> {
    #[cfg(windows)]
    {
        let requested = if target.ends_with(':') {
            format!("{target}\\")
        } else {
            target.to_string()
        };
        let requested = windows::core::HSTRING::from(requested);
        let mut root = vec![0u16; 32768];
        // SAFETY: `requested` is terminated and `root` is writable storage of the supplied size.
        unsafe { windows::Win32::Storage::FileSystem::GetVolumePathNameW(&requested, &mut root) }
            .ok()?;
        let root = windows::core::PCWSTR(root.as_ptr());
        let mut serial = 0u32;
        // SAFETY: `root` is a terminated Windows path; only the serial output is requested.
        unsafe {
            windows::Win32::Storage::FileSystem::GetVolumeInformationW(
                root,
                None,
                None,
                Some(&mut serial),
                None,
                None,
            )
        }
        .ok()?;
        Some(format!("volume:{serial:08x}"))
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(std::path::Path::new(target)).ok()?;
        Some(format!("device:{:x}", metadata.dev()))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = target;
        None
    }
}

pub(crate) fn validate(expected: &str, actual: Option<String>) -> Result<(), String> {
    let actual = actual.ok_or("Cannot identify the selected benchmark target")?;
    if actual != expected {
        return Err(
            "The selected target identity changed after review; review the benchmark start again"
                .into(),
        );
    }
    Ok(())
}

pub(crate) fn validate_target(target: &str, expected: &str) -> Result<(), String> {
    validate(expected, identity(target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_fails_closed_for_unknown_or_changed_identity() {
        assert!(validate("device:7", None).is_err());
        assert!(validate("device:7", Some("device:8".into())).is_err());
        assert!(validate("device:7", Some("device:7".into())).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_identity_uses_the_target_filesystem_device_number() {
        use std::os::unix::fs::MetadataExt;
        let target = "/";
        let expected = format!("device:{:x}", std::fs::metadata(target).unwrap().dev());
        assert_eq!(
            platform_identity(target).as_deref(),
            Some(expected.as_str())
        );
        assert!(validate_target(target, &expected).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn windows_identity_uses_the_volume_serial() {
        // The system drive from the OS, not from the SystemDrive variable (an inherited one would change what this test reads).
        let drive = crate::bench::sysvol::system_drive();
        assert!(platform_identity(&drive)
            .as_deref()
            .is_some_and(|id| id.starts_with("volume:")));
    }
}

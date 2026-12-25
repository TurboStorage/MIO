//! Safe physical drive preparation (Make RAW / Clean, or Initialize GPT + Format) for testing.
//! Every destructive operation enforces:
//! 1. `confirm_token == "ERASE"`
//! 2. `physical_info(disk_number)` refuses boot / system / paging disks
//! 3. Exact serial match against the live disk identity before running `diskpart`

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct DrivePrepInfo {
    pub disk_number: u32,
    pub model: String,
    pub serial: String,
    pub size: u64,
    pub is_boot_system_paging: bool,
    pub has_formatted_volume: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DrivePrepResult {
    pub disk_number: u32,
    pub action: String,
    pub assigned_letter: Option<String>,
    pub message: String,
}

#[cfg(windows)]
fn sanitize_label(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == ' ')
        .take(32)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(windows)]
fn sanitize_letter(raw: Option<&str>) -> Result<Option<char>, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let ch = s.chars().next().unwrap().to_ascii_uppercase();
    if !ch.is_ascii_uppercase() || s.trim_end_matches(':').len() != 1 {
        return Err("Drive letter must be a single letter A-Z".into());
    }
    Ok(Some(ch))
}

#[cfg(windows)]
fn check_prep_safety(disk_number: u32, expected_serial: &str, confirm_token: &str) -> Result<DrivePrepInfo, String> {
    if crate::local_fixture::enabled() {
        return Err("Drive preparation is disabled in fixture mode.".into());
    }
    if confirm_token != "ERASE" {
        return Err("Type ERASE and slide to confirm before preparing this disk.".into());
    }
    let info = crate::bench::physical_info(disk_number)?;
    if info.is_boot_system_paging {
        return Err(format!("Refused: PhysicalDrive{disk_number} contains boot, system, or paging data."));
    }
    let expected = expected_serial.trim();
    if expected.is_empty() || info.serial.trim() != expected {
        return Err(format!(
            "Refused: serial mismatch for PhysicalDrive{disk_number} (expected '{expected}', found '{}'). Refresh the drive list and try again.",
            info.serial.trim()
        ));
    }
    // The purge gate: also refuses generic or duplicate serials, Storage Spaces members and clustered disks.
    crate::purge::identity_gate(disk_number, expected)?;
    Ok(DrivePrepInfo {
        disk_number: info.disk_number,
        model: info.model,
        serial: info.serial,
        size: info.size,
        is_boot_system_paging: info.is_boot_system_paging,
        has_formatted_volume: info.has_formatted_volume,
    })
}

/// diskpart by full path: a copy planted beside the app would otherwise run with its rights.
#[cfg(windows)]
fn diskpart_path() -> Result<std::path::PathBuf, String> {
    let mut buf = [0u16; 260];
    let len = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() {
        return Err("Could not find the Windows system folder.".into());
    }
    Ok(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len])).join("diskpart.exe"))
}

/// What Windows cannot do is refused before the disk is cleaned, not after.
#[cfg(any(windows, test))]
fn format_refusal(fs: &str, label: &str, size: u64) -> Option<&'static str> {
    if fs == "fat32" && size > 32 << 30 {
        return Some("Windows cannot format FAT32 above 32 GiB. Choose exFAT or NTFS.");
    }
    if fs != "ntfs" && label.chars().count() > 11 {
        return Some("FAT32 and exFAT labels are limited to 11 characters.");
    }
    None
}

#[cfg(windows)]
fn letter_taken_elsewhere(letter: char, disk_number: u32) -> Result<bool, String> {
    let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
    if mask & (1 << (letter as u32 - 'A' as u32)) == 0 {
        return Ok(false);
    }
    // A letter on this disk is freed by the clean.
    let root = format!("{letter}:\\");
    Ok(!crate::bench::disk_volumes(disk_number)?.iter().any(|(_, mounts, _)| mounts.iter().any(|m| m.eq_ignore_ascii_case(&root))))
}

#[cfg(windows)]
fn run_diskpart(script: &str) -> Result<String, String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut child = Command::new(diskpart_path()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Could not launch diskpart.exe (run MapIO as Administrator): {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(script.as_bytes())
            .map_err(|e| format!("Could not send script to diskpart: {e}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("diskpart failed while running: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if !output.status.success() {
        return Err(format!(
            "diskpart exited with code {:?}. {}{}",
            output.status.code(),
            stderr,
            if stdout.is_empty() { String::new() } else { format!(" ({stdout})") }
        ));
    }
    Ok(stdout)
}

/// diskpart exits 0 for commands that failed when it reads them from stdin, so the disk itself is the evidence. The
/// script stays on stdin: a script file could be replaced by another process before elevated diskpart reads it.
/// `expect_fs` None means the disk must end up with no partitions. Some means exactly one volume, one that did not exist
/// before, carrying that filesystem; its mount paths are returned. Windows lists volume changes late, so this retries.
#[cfg(windows)]
fn confirm_prep(disk_number: u32, serial: &str, before: &[String], expect_fs: Option<&str>, output: &str) -> Result<Vec<String>, String> {
    let mut seen = String::from("the disk could not be read");
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if !crate::disk::identify().iter().any(|d| d.n == disk_number && d.serial.trim() == serial.trim()) {
            seen = "it no longer reports the same serial".into();
            continue;
        }
        match expect_fs {
            None => match crate::bench::disk_partitioned(disk_number) {
                Ok(false) => return Ok(Vec::new()),
                Ok(true) => seen = "partitions are still on the disk".into(),
                Err(e) => seen = e,
            },
            Some(fs) => match crate::bench::disk_volumes(disk_number) {
                Ok(volumes) => {
                    if let [(name, mounts, guid)] = volumes.as_slice() {
                        if name.eq_ignore_ascii_case(fs) && !before.contains(guid) {
                            return Ok(mounts.clone());
                        }
                    }
                    seen = format!("expected one new {fs} volume and found {} volume(s)", volumes.len());
                }
                Err(e) => seen = e,
            },
        }
    }
    Err(format!("diskpart did not finish the job on PhysicalDrive{disk_number}: {seen}. diskpart said: {output}"))
}

#[cfg(windows)]
#[tauri::command]
pub async fn drive_prep_info(disk_number: u32) -> Result<DrivePrepInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let info = crate::bench::physical_info(disk_number)?;
        Ok(DrivePrepInfo {
            disk_number: info.disk_number,
            model: info.model,
            serial: info.serial,
            size: info.size,
            is_boot_system_paging: info.is_boot_system_paging,
            has_formatted_volume: info.has_formatted_volume,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The index of the one disk that reports this serial. Blank, absent and shared serials are refused: any of them
/// could name the wrong disk.
#[cfg(any(not(windows), test))]
fn pick_by_serial<'a>(serials: impl Iterator<Item = Option<&'a str>>, expected: &str) -> Result<usize, String> {
    let want = expected.trim();
    if want.is_empty() {
        return Err("Refused: this disk reports no serial, so MapIO cannot be sure which disk to erase.".into());
    }
    let mut hits = serials
        .enumerate()
        .filter(|(_, s)| s.is_some_and(|s| s.trim().eq_ignore_ascii_case(want)));
    match (hits.next(), hits.next()) {
        (Some((i, _)), None) => Ok(i),
        (None, _) => Err(format!("Refused: no disk has serial '{want}'. Refresh the drive list and try again.")),
        _ => Err(format!("Refused: more than one disk has serial '{want}'.")),
    }
}

/// The disk with this serial, cleared for erasing: not the system disk, not mounted, no swap, nothing stacked on it,
/// and not claimed by the kernel (a btrfs or ZFS pool member shows none of the former).
#[cfg(not(windows))]
fn linux_prep_target(serial: &str, confirm_token: &str) -> Result<crate::linux_disk::BlockDisk, String> {
    use std::os::unix::fs::OpenOptionsExt;
    if crate::local_fixture::enabled() {
        return Err("Drive preparation is disabled in fixture mode.".into());
    }
    if confirm_token != "ERASE" {
        return Err("Type ERASE and slide to confirm before preparing this disk.".into());
    }
    let disk = linux_disk_by_serial(serial)?;
    crate::bench::audit_for_prep(&disk.name, serial)?;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_EXCL)
        .open(&disk.dev)
        .map_err(|e| format!("Refused: {} is in use ({e}).", disk.dev))?;
    Ok(disk)
}

#[cfg(not(windows))]
fn linux_disk_by_serial(serial: &str) -> Result<crate::linux_disk::BlockDisk, String> {
    let mut disks = crate::linux_disk::list_block_disks(std::path::Path::new("/sys/block"))?;
    let i = pick_by_serial(disks.iter().map(|d| d.serial.as_deref()), serial)?;
    Ok(disks.swap_remove(i))
}

#[cfg(not(windows))]
fn linux_disk_info(disk_number: u32, serial: &str) -> Result<DrivePrepInfo, String> {
    let d = linux_disk_by_serial(serial)?;
    // Blocked here is what the erase itself would refuse; the erase checks again.
    let audit = crate::bench::audit_for_prep(&d.name, serial);
    Ok(DrivePrepInfo {
        disk_number,
        model: d.model,
        serial: d.serial.unwrap_or_default(),
        size: d.size,
        is_boot_system_paging: audit.is_err(),
        has_formatted_volume: audit.unwrap_or(true),
    })
}

/// A missing tool is found before the partition table is replaced.
#[cfg(not(windows))]
fn require_tool(name: &str) -> Result<(), String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if std::env::split_paths(&path).any(|dir| dir.join(name).is_file()) {
        Ok(())
    } else {
        Err(format!("Refused: {name} is not installed. Nothing was erased."))
    }
}

#[cfg(not(windows))]
#[tauri::command]
pub async fn drive_prep_info(disk_number: u32, serial: String) -> Result<DrivePrepInfo, String> {
    tauri::async_runtime::spawn_blocking(move || linux_disk_info(disk_number, &serial))
        .await
        .map_err(|e| e.to_string())?
}

/// Clean and quick format can both TRIM the disk, and the drive may work on after that. The next benchmark on it waits first.
#[cfg(windows)]
fn owe_quiet_wait(disk_number: u32, serial: &str, what: &str) {
    let ident = crate::purge::identify_state(disk_number).map(|s| s.0).unwrap_or_default();
    crate::bench::idle_wait::owe(&[serial, &ident], what, 0);
}

#[cfg(windows)]
#[tauri::command]
pub async fn drive_prep_clean(disk_number: u32, serial: String, confirm_token: String) -> Result<DrivePrepResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let info = check_prep_safety(disk_number, &serial, &confirm_token)?;
        crate::bench::require_volumes_idle(disk_number)?;
        let script = format!("select disk {disk_number}\nclean\nexit\n");
        let ran = run_diskpart(&script);
        owe_quiet_wait(disk_number, &info.serial, "a clean");
        confirm_prep(disk_number, &info.serial, &[], None, &ran?)?;
        Ok(DrivePrepResult {
            disk_number,
            action: "clean".into(),
            assigned_letter: None,
            message: format!("PhysicalDrive{disk_number} ({}) cleaned and is now RAW for direct testing.", info.model),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(not(windows))]
#[tauri::command]
pub async fn drive_prep_clean(disk_number: u32, serial: String, confirm_token: String) -> Result<DrivePrepResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let info = linux_prep_target(&serial, &confirm_token)?;
        let dev = info.dev.clone();
        let status = std::process::Command::new("wipefs")
            .args(["-a", &dev])
            .status()
            .map_err(|e| format!("Could not run wipefs on {dev}: {e}"))?;
        if !status.success() {
            return Err(format!("wipefs exited with status {status} on {dev}."));
        }
        crate::bench::idle_wait::owe(&[&serial], "a clean", 0);
        // Make the kernel drop the old partitions, then confirm they are gone.
        let _ = std::process::Command::new("blockdev").args(["--rereadpt", &dev]).status();
        if crate::bench::audit_for_prep(&info.name, &serial)? {
            return Err(format!("{dev} still shows partitions after wipefs."));
        }
        Ok(DrivePrepResult {
            disk_number,
            action: "clean".into(),
            assigned_letter: None,
            message: format!("{dev} ({}) partition table removed. It is now RAW for direct testing.", info.model),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(windows)]
#[tauri::command]
pub async fn drive_prep_format(
    disk_number: u32,
    serial: String,
    fs: String,
    label: String,
    letter: Option<String>,
    confirm_token: String,
) -> Result<DrivePrepResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let info = check_prep_safety(disk_number, &serial, &confirm_token)?;
        let fs_norm = fs.trim().to_ascii_lowercase();
        if !matches!(fs_norm.as_str(), "ntfs" | "exfat" | "fat32") {
            return Err("Filesystem must be NTFS, exFAT, or FAT32.".into());
        }
        let safe_label = sanitize_label(&label);
        let chosen_letter = sanitize_letter(letter.as_deref())?;
        if let Some(why) = format_refusal(&fs_norm, &safe_label, info.size) {
            return Err(why.into());
        }
        if let Some(c) = chosen_letter {
            if letter_taken_elsewhere(c, disk_number)? {
                return Err(format!("Refused: drive letter {c}: is already in use. Nothing was erased."));
            }
        }
        crate::bench::require_volumes_idle(disk_number)?;
        let label_part = if safe_label.is_empty() {
            String::new()
        } else {
            format!(" label=\"{safe_label}\"")
        };
        let assign_line = match chosen_letter {
            Some(ch) => format!("assign letter={ch}"),
            None => "assign".into(),
        };
        let script = format!(
            "select disk {disk_number}\nclean\nconvert gpt\ncreate partition primary\nformat fs={fs_norm}{label_part} quick\n{assign_line}\nexit\n"
        );
        let before: Vec<String> = crate::bench::disk_volumes(disk_number)?.into_iter().map(|(_, _, guid)| guid).collect();
        let ran = run_diskpart(&script);
        owe_quiet_wait(disk_number, &info.serial, "a volume format (TRIM)");
        let mounts = confirm_prep(disk_number, &info.serial, &before, Some(&fs_norm), &ran?)?;
        // The letter is read back from the new volume: `assign` can fail while the format succeeds.
        let assigned = mounts.iter().find(|m| m.len() == 3).map(|m| m[..2].to_ascii_uppercase());
        let vol_msg = assigned.as_deref().unwrap_or("new volume");
        Ok(DrivePrepResult {
            disk_number,
            action: "format".into(),
            assigned_letter: assigned.clone(),
            message: format!(
                "PhysicalDrive{disk_number} ({}) formatted as {} ({vol_msg}). Ready for file-based testing.",
                info.model,
                fs_norm.to_ascii_uppercase()
            ),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(not(windows))]
#[tauri::command]
pub async fn drive_prep_format(
    disk_number: u32,
    serial: String,
    fs: String,
    label: String,
    _letter: Option<String>,
    confirm_token: String,
) -> Result<DrivePrepResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let info = linux_prep_target(&serial, &confirm_token)?;
        let dev = info.dev.clone();
        let fs_norm = fs.trim().to_ascii_lowercase();
        let (mkfs_bin, mkfs_args): (&str, Vec<String>) = match fs_norm.as_str() {
            "ext4" => ("mkfs.ext4", if label.trim().is_empty() { vec!["-F".into()] } else { vec!["-F".into(), "-L".into(), label.trim().to_owned()] }),
            "exfat" => ("mkfs.exfat", if label.trim().is_empty() { vec![] } else { vec!["-n".into(), label.trim().to_owned()] }),
            "fat32" | "vfat" => ("mkfs.vfat", if label.trim().is_empty() { vec!["-F".into(), "32".into()] } else { vec!["-F".into(), "32".into(), "-n".into(), label.trim().to_owned()] }),
            "ntfs" => ("mkfs.ntfs", if label.trim().is_empty() { vec!["-Q".into()] } else { vec!["-Q".into(), "-L".into(), label.trim().to_owned()] }),
            _ => return Err("Filesystem must be ext4, NTFS, exFAT, or FAT32.".into()),
        };
        require_tool("parted")?;
        require_tool(mkfs_bin)?;
        let status = std::process::Command::new("parted")
            .args(["-s", &dev, "mklabel", "gpt", "mkpart", "primary", "0%", "100%"])
            .status()
            .map_err(|e| format!("Could not run parted on {dev}: {e}"))?;
        if !status.success() {
            return Err(format!("parted exited with status {status} on {dev}."));
        }
        let part = if dev.contains("nvme") || dev.contains("mmcblk") { format!("{dev}p1") } else { format!("{dev}1") };
        // The partition node appears a moment after parted returns.
        let _ = std::process::Command::new("udevadm").arg("settle").status();
        let mut cmd = std::process::Command::new(mkfs_bin);
        cmd.args(&mkfs_args).arg(&part);
        let ran = cmd.status();
        // mkfs trims the whole volume, and the drive may work on after that. The next benchmark on it waits first.
        crate::bench::idle_wait::owe(&[&serial], "a volume format (TRIM)", 0);
        let mk_status = ran.map_err(|e| format!("Could not run {mkfs_bin} on {part}: {e}"))?;
        if !mk_status.success() {
            return Err(format!("{mkfs_bin} exited with status {mk_status} on {part}."));
        }
        Ok(DrivePrepResult {
            disk_number,
            action: "format".into(),
            assigned_letter: None,
            message: format!("{part} ({}) formatted as {}. Ready to mount for file-based testing.", info.model, fs_norm.to_ascii_uppercase()),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::{format_refusal, pick_by_serial};

    #[test]
    fn formats_windows_cannot_do_are_refused_before_the_erase() {
        assert!(format_refusal("fat32", "x", 64 << 30).is_some());
        assert!(format_refusal("exfat", "twelve-chars", 1 << 30).is_some());
        assert!(format_refusal("ntfs", "twelve-chars", 64 << 30).is_none());
        assert!(format_refusal("fat32", "eleven-char", 32 << 30).is_none());
    }

    #[test]
    fn a_disk_is_picked_only_by_one_non_blank_serial() {
        let disks = [Some("AAA"), None, Some("BBB"), Some("CCC"), Some("CCC")];
        let pick = |want: &str| pick_by_serial(disks.iter().copied(), want);
        assert_eq!(pick(" bbb "), Ok(2));
        assert!(pick("").is_err(), "a blank serial never matches a disk without one");
        assert!(pick("ZZZ").is_err());
        assert!(pick("CCC").is_err(), "a shared serial is refused");
    }

    /// Runs the real diskpart, lock and confirm steps on a virtual disk this test creates. Needs admin and
    /// MAPIO_PREP_VHD = path of a .vhdx file that does not exist yet.
    #[cfg(windows)]
    #[test]
    #[ignore = "creates and erases a virtual disk; needs admin and MAPIO_PREP_VHD"]
    fn format_and_clean_a_throwaway_virtual_disk() {
        use super::{confirm_prep, run_diskpart};
        let path = std::env::var("MAPIO_PREP_VHD").expect("MAPIO_PREP_VHD");
        assert!(path.ends_with(".vhdx") && !std::path::Path::new(&path).exists(), "a new .vhdx path is required");
        let before: Vec<u32> = crate::disk::identify().iter().map(|d| d.n).collect();
        run_diskpart(&format!("create vdisk file=\"{path}\" maximum=256 type=expandable\nattach vdisk\nexit\n")).unwrap();
        struct Detach(String);
        impl Drop for Detach {
            fn drop(&mut self) {
                let _ = super::run_diskpart(&format!("select vdisk file=\"{}\"\ndetach vdisk\nexit\n", self.0));
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _detach = Detach(path);
        std::thread::sleep(std::time::Duration::from_secs(3));
        let new: Vec<_> = crate::disk::identify().into_iter().filter(|d| !before.contains(&d.n)).collect();
        let [disk] = new.as_slice() else { panic!("expected exactly one new disk, found {}", new.len()) };
        // Nothing is erased unless the new disk is the virtual one just made.
        assert!(disk.model.contains("Virtual") && disk.size == 256 << 20, "{} {}", disk.model, disk.size);
        let n = disk.n;

        crate::bench::require_volumes_idle(n).unwrap();
        let out = run_diskpart(&format!("select disk {n}\nclean\nconvert gpt\ncreate partition primary\nformat fs=ntfs quick\nassign\nexit\n")).unwrap();
        let mounts = confirm_prep(n, &disk.serial, &[], Some("ntfs"), &out).unwrap();
        let root = mounts.iter().find(|m| m.len() == 3).expect("a drive letter").clone();
        assert!(crate::bench::disk_partitioned(n).unwrap());

        let held = std::fs::File::create(format!("{root}held.bin")).unwrap();
        assert!(crate::bench::require_volumes_idle(n).unwrap_err().contains("in use"), "an open file refuses the erase");
        drop(held);
        crate::bench::require_volumes_idle(n).unwrap();

        // The same volume is not a new one, so a format that did nothing is not reported as done.
        let now: Vec<String> = crate::bench::disk_volumes(n).unwrap().into_iter().map(|v| v.2).collect();
        assert!(confirm_prep(n, &disk.serial, &now, Some("ntfs"), "").is_err());

        let out = run_diskpart(&format!("select disk {n}\nclean\nexit\n")).unwrap();
        confirm_prep(n, &disk.serial, &[], None, &out).unwrap();
        assert!(!crate::bench::disk_partitioned(n).unwrap());
    }
}

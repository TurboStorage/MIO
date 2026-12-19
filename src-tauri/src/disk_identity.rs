//! Windows drive identity by IOCTL: the light lookup a benchmark records (model, revision, bus, serial) and the
//! extent and descriptor parsers it uses. Moved here from disk.rs, which needs the gui feature's crates; this module
//! builds without the gui feature. Handles are opened with no access rights; nothing reads the media.

use std::ffi::c_void;

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::IO::DeviceIoControl;

pub(crate) const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
pub(crate) const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
pub(crate) const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
pub(crate) const GENERIC_READ: u32 = 0x8000_0000;
pub(crate) const GENERIC_WRITE: u32 = 0x4000_0000;

pub(crate) fn open_dev(path: &str, access: u32) -> Option<HANDLE> {
    unsafe { CreateFileW(&HSTRING::from(path), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok() }
}

pub(crate) fn ioctl(h: HANDLE, code: u32, input: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut ret = 0u32;
    unsafe {
        DeviceIoControl(
            h,
            code,
            Some(input.as_ptr() as *const c_void),
            input.len() as u32,
            Some(out.as_mut_ptr() as *mut c_void),
            out.len() as u32,
            Some(&mut ret),
            None,
        )
        .ok()?;
    }
    Some(ret as usize)
}

pub(crate) fn rd_u32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
}
pub(crate) fn rd_u64(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap())).unwrap_or(0)
}
pub(crate) fn cstr_at(b: &[u8], off: usize) -> String {
    if off == 0 || off >= b.len() {
        return String::new();
    }
    let end = b[off..].iter().position(|&c| c == 0).map(|e| off + e).unwrap_or(b.len());
    String::from_utf8_lossy(&b[off..end]).trim().to_string()
}

pub(crate) fn bus_name(t: u32) -> &'static str {
    match t {
        1 => "SCSI",
        3 => "ATA",
        7 => "USB",
        8 => "RAID",
        10 => "SAS",
        11 => "SATA",
        12 => "SD",
        13 => "MMC",
        14 => "Virtual",
        15 => "File-backed",
        16 => "Spaces",
        17 => "NVMe",
        18 => "SCM",
        19 => "UFS",
        _ => "Other",
    }
}

/// What a benchmark records about the drive it ran on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DriveIdent {
    pub model: String,
    /// The device's reported product revision (on NVMe this is the firmware revision).
    pub revision: String,
    pub serial: String,
    pub bus: String,
}

/// STORAGE_DEVICE_DESCRIPTOR (winioctl.h, SDK 10.0.26100): VendorIdOffset @12, ProductIdOffset @16,
/// ProductRevisionOffset @20, SerialNumberOffset @24, BusType @28. `got` = bytes the IOCTL returned; offsets outside it
/// read as empty.
pub fn parse_device_descriptor(buf: &[u8], got: usize) -> DriveIdent {
    let b = &buf[..got.min(buf.len())];
    let vendor = cstr_at(b, rd_u32(b, 12) as usize);
    let product = cstr_at(b, rd_u32(b, 16) as usize);
    DriveIdent {
        model: [vendor, product].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" "),
        revision: cstr_at(b, rd_u32(b, 20) as usize),
        serial: cstr_at(b, rd_u32(b, 24) as usize),
        bus: if b.len() >= 32 { bus_name(rd_u32(b, 28)).to_string() } else { String::new() },
    }
}

/// The one disk number of a VOLUME_DISK_EXTENTS answer { NumberOfDiskExtents u32, pad, DISK_EXTENT { DiskNumber u32,
/// pad, StartingOffset i64, ExtentLength i64 } } (winioctl.h); None for no extent, a spanned volume, or a short answer.
pub fn single_extent_disk(buf: &[u8], got: usize) -> Option<u32> {
    let b = &buf[..got.min(buf.len())];
    if b.len() < 8 + 24 || rd_u32(b, 0) != 1 {
        return None;
    }
    Some(rd_u32(b, 8))
}

/// GET_LENGTH_INFO (winioctl.h, SDK 10.0.26100): { LARGE_INTEGER Length } = 8 bytes at offset 0. `got` = bytes returned;
/// a short answer or a zero length is None.
pub fn parse_length_info(buf: &[u8], got: usize) -> Option<u64> {
    let b = &buf[..got.min(buf.len())];
    if b.len() < 8 {
        return None;
    }
    Some(rd_u64(b, 0)).filter(|n| *n > 0)
}

/// Size in bytes of the WHOLE physical disk under a drive letter (not the volume's size): the letter's one disk number,
/// then IOCTL_DISK_GET_LENGTH_INFO on `\\.\PhysicalDriveN` opened with no access rights. Read-only, nothing read from
/// the media. None when the letter is not on exactly one physical disk or a query fails.
pub fn disk_bytes_for_letter(drive: &str) -> Option<u64> {
    let n = physical_disk_for_letter(drive)?;
    // IOCTL_DISK_GET_LENGTH_INFO is FILE_READ_ACCESS: a handle with no access rights gets nothing back. Read access only;
    // nothing is read from or written to the disk.
    let disk = open_dev(&format!("\\\\.\\PhysicalDrive{n}"), GENERIC_READ)?;
    let mut buf = [0u8; 8];
    let got = ioctl(disk, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut buf);
    // SAFETY: `disk` was opened above and is not used after this.
    unsafe {
        let _ = CloseHandle(disk);
    }
    parse_length_info(&buf, got?)
}

/// The physical disk number under a drive letter, or None when the letter is not on exactly one physical disk.
pub fn physical_disk_for_letter(drive: &str) -> Option<u32> {
    let b = drive.as_bytes();
    if b.len() != 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return None;
    }
    let vol = open_dev(&format!("\\\\.\\{drive}"), 0)?;
    let mut ext = vec![0u8; 512];
    let got = ioctl(vol, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut ext);
    // SAFETY: `vol` was opened above and is not used after this.
    unsafe {
        let _ = CloseHandle(vol);
    }
    single_extent_disk(&ext, got?)
}

/// Light identity lookup for a benchmark: `\\.\X:` opened with no access rights for
/// IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, then that `\\.\PhysicalDriveN` (no access rights) for
/// IOCTL_STORAGE_QUERY_PROPERTY. No PowerShell, no other devices, nothing read from the media. None when the letter is
/// not on exactly one physical disk (RAM disk, spanned volume) or a query fails.
pub fn identity_for_letter(drive: &str) -> Option<DriveIdent> {
    let b = drive.as_bytes();
    if b.len() != 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return None;
    }
    let vol = open_dev(&format!("\\\\.\\{drive}"), 0)?;
    let mut ext = vec![0u8; 512];
    let got = ioctl(vol, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut ext);
    // SAFETY: `vol` was opened above and is not used after this.
    unsafe {
        let _ = CloseHandle(vol);
    }
    let n = single_extent_disk(&ext, got?)?;
    let disk = open_dev(&format!("\\\\.\\PhysicalDrive{n}"), 0)?;
    // STORAGE_PROPERTY_QUERY { StorageDeviceProperty = 0, PropertyStandardQuery = 0 }
    let q = [0u8; 12];
    let mut buf = vec![0u8; 4096];
    let got = ioctl(disk, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut buf);
    // SAFETY: `disk` was opened above and is not used after this.
    unsafe {
        let _ = CloseHandle(disk);
    }
    Some(parse_device_descriptor(&buf, got?))
}

#[cfg(test)]
mod tests {
    use super::parse_length_info;

    #[test]
    fn length_info_is_one_le_u64_and_short_or_zero_answers_are_none() {
        // GET_LENGTH_INFO { LARGE_INTEGER Length }: a 2 TB E18, 2,000,398,934,016 bytes.
        let b = 2_000_398_934_016u64.to_le_bytes();
        assert_eq!(parse_length_info(&b, 8), Some(2_000_398_934_016));
        assert_eq!(parse_length_info(&b, 7), None, "short answer");
        assert_eq!(parse_length_info(&b[..4], 8), None, "buffer shorter than `got` claims");
        assert_eq!(parse_length_info(&[0u8; 8], 8), None, "zero length is unknown");
    }
}

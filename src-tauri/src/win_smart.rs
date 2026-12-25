//! Read-only NVMe SMART / Health Information on Windows: IOCTL_STORAGE_QUERY_PROPERTY with
//! StorageDeviceProtocolSpecificProperty asks for log page 02h. The drive is opened with no access rights and the
//! request is a property query, so nothing here can write to it. Never call it while the drive is under test.
use crate::disk_identity::{ioctl, open_dev, IOCTL_STORAGE_QUERY_PROPERTY};
use windows::Win32::Foundation::CloseHandle;
use crate::nvme_smart::{parse_smart, to_snapshot, Smart};

const STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY: u32 = 50;
const PROTOCOL_TYPE_NVME: u32 = 3;
const NVME_DATA_TYPE_LOG_PAGE: u32 = 2;
const LOG_HEALTH_INFO: u32 = 2;
const LOG_BYTES: usize = 512;
/// STORAGE_PROPERTY_QUERY (8 bytes + 4 padded AdditionalParameters) is followed by STORAGE_PROTOCOL_SPECIFIC_DATA
/// (10 DWORDs). The returned descriptor is { Version, Size } then the same structure, then the log.
const QUERY_HEADER: usize = 8;
const PROTOCOL_DATA_BYTES: usize = 40;

/// The query buffer for the SMART log. The protocol data starts where `AdditionalParameters` would, at offset 8.
pub fn smart_query() -> Vec<u8> {
    let mut b = vec![0u8; QUERY_HEADER + PROTOCOL_DATA_BYTES + LOG_BYTES];
    let put = |b: &mut Vec<u8>, off: usize, v: u32| b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut b, 0, STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY);
    put(&mut b, 4, 0); // PropertyStandardQuery
    let d = QUERY_HEADER;
    put(&mut b, d, PROTOCOL_TYPE_NVME);
    put(&mut b, d + 4, NVME_DATA_TYPE_LOG_PAGE);
    put(&mut b, d + 8, LOG_HEALTH_INFO);
    put(&mut b, d + 12, 0); // sub value: log offset 0 (Microsoft's NVMe sample)
    put(&mut b, d + 16, PROTOCOL_DATA_BYTES as u32); // ProtocolDataOffset, from the start of the protocol data
    put(&mut b, d + 20, LOG_BYTES as u32);
    put(&mut b, d + 36, 1); // ProtocolDataRequestSubValue4 bit 0 RetainAsynEvent: the read clears no asynchronous event
    b
}

/// The 512 log bytes inside the returned buffer, or None when the descriptor does not describe NVMe log data.
pub fn log_bytes(out: &[u8], got: usize) -> Option<&[u8]> {
    let out = &out[..got.min(out.len())];
    if out.len() < QUERY_HEADER + PROTOCOL_DATA_BYTES { return None; }
    let rd = |o: usize| u32::from_le_bytes([out[o], out[o + 1], out[o + 2], out[o + 3]]) as usize;
    let d = QUERY_HEADER;
    if rd(d) != PROTOCOL_TYPE_NVME as usize || rd(d + 4) != NVME_DATA_TYPE_LOG_PAGE as usize { return None; }
    let (off, len) = (rd(d + 16), rd(d + 20));
    let start = d.checked_add(off)?;
    if len < LOG_BYTES { return None; }
    out.get(start..start.checked_add(LOG_BYTES)?)
}

/// SMART for `\\.\PhysicalDrive<n>`. None when it is not NVMe, the driver refuses the query, or the reply is malformed.
pub fn read_smart(physical_drive: u32) -> Option<Smart> {
    let h = open_dev(&format!(r"\\.\PhysicalDrive{physical_drive}"), 0)?;
    let q = smart_query();
    let mut out = vec![0u8; q.len()];
    let got = crate::drive_query::usb_paced(physical_drive, || ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut out));
    unsafe { let _ = CloseHandle(h); }
    if let Some(log) = got.and_then(|got| log_bytes(&out, got)) { return parse_smart(log); }
    // A driver that refuses Windows' query may have its own way to the drive.
    let command = drive_routes::Command::Log { id: LOG_HEALTH_INFO as u8, length: LOG_BYTES };
    parse_smart(&crate::drive_query::read(physical_drive, command).ok()?.1)
}

pub fn snapshot(physical_drive: u32, now_ms: u64) -> Option<crate::bench_schema::SmartSnapshot> {
    let s = read_smart(physical_drive)?;
    Some(to_snapshot(&s, "physical_drive", &physical_drive.to_string(), now_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_asks_for_the_health_log_and_nothing_else() {
        let q = smart_query();
        assert_eq!(q.len(), 8 + 40 + 512);
        let rd = |o: usize| u32::from_le_bytes(q[o..o + 4].try_into().unwrap());
        assert_eq!((rd(0), rd(4)), (50, 0), "protocol-specific property, standard query (not a set)");
        assert_eq!((rd(8), rd(12), rd(16), rd(20)), (3, 2, 2, 0), "NVMe, log page, id 02h, offset 0");
        assert_eq!((rd(24), rd(28)), (40, 512));
        assert_eq!(rd(44), 1, "SubValue4 bit 0 RetainAsynEvent: the read clears no asynchronous event");
        assert!(q[48..].iter().all(|&b| b == 0));
    }

    #[test]
    fn the_log_is_found_where_the_descriptor_says() {
        let mut out = vec![0u8; 8 + 40 + 512];
        out[8..12].copy_from_slice(&3u32.to_le_bytes());
        out[12..16].copy_from_slice(&2u32.to_le_bytes());
        out[24..28].copy_from_slice(&40u32.to_le_bytes());
        out[28..32].copy_from_slice(&512u32.to_le_bytes());
        out[48] = 0x04; out[49..51].copy_from_slice(&(273u16 + 40).to_le_bytes());
        let s = parse_smart(log_bytes(&out, out.len()).unwrap()).unwrap();
        assert_eq!((s.critical_warning, s.temperature_c), (4, 40));
        assert!(log_bytes(&out, 40).is_none(), "a short reply is refused");
        let mut bad = out.clone(); bad[8] = 2; // ATA, not NVMe
        assert!(log_bytes(&bad, bad.len()).is_none());
        let mut far = out.clone(); far[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(log_bytes(&far, far.len()).is_none(), "an offset past the buffer is refused, not wrapped");
    }

    /// Run by hand: reads PhysicalDrive0's health log (a read-only query).
    #[test]
    #[ignore = "opens the PhysicalDrive0 device and reads its SMART property: needs administrator and a real drive"]
    fn live_smart() {
        let h = open_dev(&format!(r"\\.\PhysicalDrive{}", 0), 0);
        println!("open: {}", h.is_some());
        if let Some(h) = h {
            let q = smart_query();
            let mut out = vec![0u8; q.len()];
            let got = ioctl(h, IOCTL_STORAGE_QUERY_PROPERTY, &q, &mut out);
            println!("ioctl: {got:?} last_error={}", unsafe { windows::Win32::Foundation::GetLastError().0 });
            unsafe { let _ = CloseHandle(h); }
        }
        println!("{:?}", read_smart(0));
    }
}

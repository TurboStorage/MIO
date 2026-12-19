//! NVMe SMART / Health Information log (Log ID 02h) decoder.
//!
//! Pure functions over byte slices. The log is 512 bytes, little-endian, per
//! the NVMe Base Specification 2.x "SMART / Health Information Log Page"
//! figure. Only the first 232 bytes are decoded; anything past 512 is ignored.

/// Full length of the SMART / Health Information log page.
pub const SMART_LOG_LEN: usize = 512;

/// Smallest buffer that holds every decoded field (through offset 231).
pub const SMART_LOG_MIN_LEN: usize = 232;

/// Decoded SMART / Health Information log page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SmartLog {
    /// Byte 0. Bit field, see the helper methods.
    pub critical_warning: u8,
    /// Bytes 1-2. Composite temperature in Kelvin.
    pub composite_temp_k: u16,
    /// Byte 3. Available spare, percent.
    pub available_spare: u8,
    /// Byte 4. Available spare threshold, percent.
    pub available_spare_threshold: u8,
    /// Byte 5. Percentage used (may exceed 100).
    pub percentage_used: u8,
    /// Byte 6. Endurance group critical warning summary.
    pub endurance_group_critical_warning: u8,
    /// Bytes 32-47. Data units read (1000 x 512 bytes each).
    pub data_units_read: u128,
    /// Bytes 48-63. Data units written (1000 x 512 bytes each).
    pub data_units_written: u128,
    /// Bytes 64-79. Host read commands.
    pub host_read_commands: u128,
    /// Bytes 80-95. Host write commands.
    pub host_write_commands: u128,
    /// Bytes 96-111. Controller busy time, minutes.
    pub controller_busy_time: u128,
    /// Bytes 112-127. Power cycles.
    pub power_cycles: u128,
    /// Bytes 128-143. Power on hours.
    pub power_on_hours: u128,
    /// Bytes 144-159. Unsafe shutdowns.
    pub unsafe_shutdowns: u128,
    /// Bytes 160-175. Media and data integrity errors.
    pub media_errors: u128,
    /// Bytes 176-191. Number of error information log entries.
    pub error_log_entries: u128,
    /// Bytes 192-195. Warning composite temperature time, minutes.
    pub warning_temp_time_min: u32,
    /// Bytes 196-199. Critical composite temperature time, minutes.
    pub critical_temp_time_min: u32,
    /// Bytes 200-215. Temperature sensors 1-8 in Kelvin. A raw value of 0
    /// means the sensor is not implemented and decodes to `None`.
    pub temp_sensors: [Option<u16>; 8],
    /// Bytes 216-219. Thermal management temperature 1 transition count.
    pub tmt1_count: u32,
    /// Bytes 220-223. Thermal management temperature 2 transition count.
    pub tmt2_count: u32,
    /// Bytes 224-227. Total time under thermal management temperature 1, seconds.
    pub tmt1_total_s: u32,
    /// Bytes 228-231. Total time under thermal management temperature 2, seconds.
    pub tmt2_total_s: u32,
}

impl SmartLog {
    /// Critical warning bit 0: available spare is below the threshold.
    pub fn spare_below(&self) -> bool {
        self.critical_warning & 0x01 != 0
    }

    /// Critical warning bit 1: temperature is above or below the threshold.
    pub fn temp_threshold(&self) -> bool {
        self.critical_warning & 0x02 != 0
    }

    /// Critical warning bit 2: NVM subsystem reliability is degraded.
    pub fn reliability_degraded(&self) -> bool {
        self.critical_warning & 0x04 != 0
    }

    /// Critical warning bit 3: media has been placed in read-only mode.
    pub fn read_only(&self) -> bool {
        self.critical_warning & 0x08 != 0
    }

    /// Critical warning bit 4: the volatile memory backup device has failed.
    pub fn volatile_backup_failed(&self) -> bool {
        self.critical_warning & 0x10 != 0
    }

    /// Critical warning bit 5: persistent memory region is read-only or
    /// unreliable.
    pub fn pmr_read_only(&self) -> bool {
        self.critical_warning & 0x20 != 0
    }
}

fn u16_at(d: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([d[off], d[off + 1]])
}

fn u32_at(d: &[u8], off: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&d[off..off + 4]);
    u32::from_le_bytes(b)
}

fn u128_at(d: &[u8], off: usize) -> u128 {
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[off..off + 16]);
    u128::from_le_bytes(b)
}

/// Decode a SMART / Health Information log page.
///
/// Returns `None` when `d` is shorter than 232 bytes. Longer buffers are
/// read only through their first 512 bytes.
pub fn parse_smart_log(d: &[u8]) -> Option<SmartLog> {
    if d.len() < SMART_LOG_MIN_LEN {
        return None;
    }
    let d = &d[..d.len().min(SMART_LOG_LEN)];

    let mut temp_sensors = [None; 8];
    for (i, slot) in temp_sensors.iter_mut().enumerate() {
        let raw = u16_at(d, 200 + 2 * i);
        *slot = if raw == 0 { None } else { Some(raw) };
    }

    Some(SmartLog {
        critical_warning: d[0],
        composite_temp_k: u16_at(d, 1),
        available_spare: d[3],
        available_spare_threshold: d[4],
        percentage_used: d[5],
        endurance_group_critical_warning: d[6],
        data_units_read: u128_at(d, 32),
        data_units_written: u128_at(d, 48),
        host_read_commands: u128_at(d, 64),
        host_write_commands: u128_at(d, 80),
        controller_busy_time: u128_at(d, 96),
        power_cycles: u128_at(d, 112),
        power_on_hours: u128_at(d, 128),
        unsafe_shutdowns: u128_at(d, 144),
        media_errors: u128_at(d, 160),
        error_log_entries: u128_at(d, 176),
        warning_temp_time_min: u32_at(d, 192),
        critical_temp_time_min: u32_at(d, 196),
        temp_sensors,
        tmt1_count: u32_at(d, 216),
        tmt2_count: u32_at(d, 220),
        tmt1_total_s: u32_at(d, 224),
        tmt2_total_s: u32_at(d, 228),
    })
}

/// Convert SMART data units to bytes. One data unit is 1000 x 512 bytes.
/// Saturates at `u128::MAX` instead of overflowing.
pub fn data_units_to_bytes(units: u128) -> u128 {
    units.saturating_mul(1000).saturating_mul(512)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Write `bytes` into `b` at `off`, little-endian as the caller passes them.
    fn put(b: &mut [u8], off: usize, bytes: &[u8]) {
        b[off..off + bytes.len()].copy_from_slice(bytes);
    }

    /// A 512-byte page with a non-trivial background pattern, so a decoder
    /// that reads the wrong offset or ignores a byte is caught. Every field
    /// is then written at its spec offset with literal offsets, so the test
    /// does not share an encoder with the decoder.
    fn fixture() -> (Vec<u8>, SmartLog) {
        let mut b: Vec<u8> = (0..SMART_LOG_LEN)
            .map(|i| (i as u8).wrapping_mul(29).wrapping_add(0x11))
            .collect();

        put(&mut b, 0, &[0x2A]); // critical_warning
        put(&mut b, 1, &0x0159u16.to_le_bytes()); // composite temp
        put(&mut b, 3, &[97]); // available spare
        put(&mut b, 4, &[10]); // spare threshold
        put(&mut b, 5, &[3]); // percentage used
        put(&mut b, 6, &[0x05]); // endurance group critical warning

        put(&mut b, 32, &0x0102_0304_0506_0708_090A_0B0C_0D0E_0F10u128.to_le_bytes());
        put(&mut b, 48, &0x1112_1314_1516_1718_191A_1B1C_1D1E_1F20u128.to_le_bytes());
        put(&mut b, 64, &0x2122_2324_2526_2728_292A_2B2C_2D2E_2F30u128.to_le_bytes());
        put(&mut b, 80, &0x3132_3334_3536_3738_393A_3B3C_3D3E_3F40u128.to_le_bytes());
        put(&mut b, 96, &0x4142_4344_4546_4748_494A_4B4C_4D4E_4F50u128.to_le_bytes());
        put(&mut b, 112, &0x5152_5354_5556_5758_595A_5B5C_5D5E_5F60u128.to_le_bytes());
        put(&mut b, 128, &0x6162_6364_6566_6768_696A_6B6C_6D6E_6F70u128.to_le_bytes());
        put(&mut b, 144, &0x7172_7374_7576_7778_797A_7B7C_7D7E_7F80u128.to_le_bytes());
        put(&mut b, 160, &0x8182_8384_8586_8788_898A_8B8C_8D8E_8F90u128.to_le_bytes());
        put(&mut b, 176, &0x9192_9394_9596_9798_999A_9B9C_9D9E_9FA0u128.to_le_bytes());

        put(&mut b, 192, &0xAABB_CCDDu32.to_le_bytes());
        put(&mut b, 196, &0x1122_3344u32.to_le_bytes());

        let sensors: [u16; 8] = [0x0100, 0, 0x0301, 0x0302, 0, 0, 0x0444, 0xFFFE];
        for (i, s) in sensors.iter().enumerate() {
            put(&mut b, 200 + 2 * i, &s.to_le_bytes());
        }

        put(&mut b, 216, &0x1000_0001u32.to_le_bytes());
        put(&mut b, 220, &0x2000_0002u32.to_le_bytes());
        put(&mut b, 224, &0x3000_0003u32.to_le_bytes());
        put(&mut b, 228, &0x4000_0004u32.to_le_bytes());

        let expected = SmartLog {
            critical_warning: 0x2A,
            composite_temp_k: 0x0159,
            available_spare: 97,
            available_spare_threshold: 10,
            percentage_used: 3,
            endurance_group_critical_warning: 0x05,
            data_units_read: 0x0102_0304_0506_0708_090A_0B0C_0D0E_0F10,
            data_units_written: 0x1112_1314_1516_1718_191A_1B1C_1D1E_1F20,
            host_read_commands: 0x2122_2324_2526_2728_292A_2B2C_2D2E_2F30,
            host_write_commands: 0x3132_3334_3536_3738_393A_3B3C_3D3E_3F40,
            controller_busy_time: 0x4142_4344_4546_4748_494A_4B4C_4D4E_4F50,
            power_cycles: 0x5152_5354_5556_5758_595A_5B5C_5D5E_5F60,
            power_on_hours: 0x6162_6364_6566_6768_696A_6B6C_6D6E_6F70,
            unsafe_shutdowns: 0x7172_7374_7576_7778_797A_7B7C_7D7E_7F80,
            media_errors: 0x8182_8384_8586_8788_898A_8B8C_8D8E_8F90,
            error_log_entries: 0x9192_9394_9596_9798_999A_9B9C_9D9E_9FA0,
            warning_temp_time_min: 0xAABB_CCDD,
            critical_temp_time_min: 0x1122_3344,
            temp_sensors: [
                Some(0x0100),
                None,
                Some(0x0301),
                Some(0x0302),
                None,
                None,
                Some(0x0444),
                Some(0xFFFE),
            ],
            tmt1_count: 0x1000_0001,
            tmt2_count: 0x2000_0002,
            tmt1_total_s: 0x3000_0003,
            tmt2_total_s: 0x4000_0004,
        };
        (b, expected)
    }

    #[test]
    fn fixture_round_trips_every_field() {
        let (b, expected) = fixture();
        assert_eq!(parse_smart_log(&b), Some(expected));
    }

    #[test]
    fn short_buffer_is_none() {
        assert_eq!(parse_smart_log(&[0u8; 231]), None);
        assert_eq!(parse_smart_log(&[]), None);
    }

    #[test]
    fn exactly_232_bytes_decodes() {
        let (b, expected) = fixture();
        assert_eq!(parse_smart_log(&b[..SMART_LOG_MIN_LEN]), Some(expected));
    }

    #[test]
    fn longer_buffer_reads_only_first_512() {
        let (b, expected) = fixture();
        let mut long = b.clone();
        long.extend_from_slice(&[0xFF; 1024]);
        assert_eq!(parse_smart_log(&long), Some(expected));
    }

    #[test]
    fn sensor_zero_is_none() {
        let mut b = vec![0u8; SMART_LOG_LEN];
        put(&mut b, 200, &0u16.to_le_bytes()); // sensor 1 not implemented
        put(&mut b, 202, &0x0133u16.to_le_bytes()); // sensor 2 present
        let log = parse_smart_log(&b).unwrap();
        assert_eq!(log.temp_sensors[0], None);
        assert_eq!(log.temp_sensors[1], Some(0x0133));
        assert!(log.temp_sensors[2..].iter().all(|s| s.is_none()));
    }

    #[test]
    fn u128_high_byte_decodes() {
        let mut b = vec![0u8; SMART_LOG_LEN];
        put(&mut b, 32, &1u128.to_le_bytes());
        b[47] = 0x80; // top byte of data_units_read
        let log = parse_smart_log(&b).unwrap();
        assert_eq!(log.data_units_read, (0x80u128 << 120) | 1);

        put(&mut b, 128, &u128::MAX.to_le_bytes());
        let log = parse_smart_log(&b).unwrap();
        assert_eq!(log.power_on_hours, u128::MAX);
    }

    #[test]
    fn critical_warning_bit_helpers() {
        let mut log = parse_smart_log(&[0u8; SMART_LOG_MIN_LEN]).unwrap();
        assert!(!log.spare_below());
        assert!(!log.temp_threshold());
        assert!(!log.reliability_degraded());
        assert!(!log.read_only());
        assert!(!log.volatile_backup_failed());
        assert!(!log.pmr_read_only());

        log.critical_warning = 0x01;
        assert!(log.spare_below() && !log.temp_threshold());

        log.critical_warning = 0x02;
        assert!(log.temp_threshold() && !log.spare_below());

        log.critical_warning = 0x04;
        assert!(log.reliability_degraded() && !log.read_only());

        log.critical_warning = 0x08;
        assert!(log.read_only() && !log.volatile_backup_failed());

        log.critical_warning = 0x10;
        assert!(log.volatile_backup_failed() && !log.pmr_read_only());

        log.critical_warning = 0x20;
        assert!(log.pmr_read_only() && !log.spare_below());

        // Bits 6-7 are reserved; no helper reports them.
        log.critical_warning = 0xC0;
        assert!(!log.spare_below() && !log.temp_threshold());
        assert!(!log.reliability_degraded() && !log.read_only());
        assert!(!log.volatile_backup_failed() && !log.pmr_read_only());

        log.critical_warning = 0x3F;
        assert!(log.spare_below() && log.temp_threshold());
        assert!(log.reliability_degraded() && log.read_only());
        assert!(log.volatile_backup_failed() && log.pmr_read_only());
    }

    #[test]
    fn data_units_conversion() {
        assert_eq!(data_units_to_bytes(0), 0);
        assert_eq!(data_units_to_bytes(1), 512_000);
        assert_eq!(data_units_to_bytes(1_000), 512_000_000);
        assert_eq!(data_units_to_bytes(u128::MAX), u128::MAX);
        assert_eq!(data_units_to_bytes(u128::MAX / 2), u128::MAX);
    }
}

//! NVMe passthrough engine: NVMe reads and writes sent straight to the driver, skipping the file system
//! and the block layer, for a device-ceiling figure. The user setting is `Tuning::engine = passthrough` (fio
//! `ioengine=io_uring_cmd`, `cmd_type=nvme`); raw NVMe targets only, behind the raw gates.
//!
//! Layout: the command encoders are pure and run on every OS, so their bytes are tested with fixtures and never reach
//! a device. Linux submits `IORING_OP_URING_CMD` (`NVME_URING_CMD_IO`) on the NVMe generic character device
//! (`/dev/ngXnY`), the path t/io_uring `-u 1` and fio `io_uring_cmd` use. Windows sends SCSI READ(16) / WRITE(16) with
//! IOCTL_SCSI_PASS_THROUGH_DIRECT on `\\.\PhysicalDriveN`; StorNVMe translates them to NVM Read / Write (Microsoft
//! Learn, "StorNVMe SCSI Translation Support"). IOCTL_STORAGE_PROTOCOL_COMMAND is not used: its NVMe I/O opcodes are
//! vendor-specific only.
//!
//! Gate: every worker open goes through the existing raw-device gate (serial check before and on the live handle, the
//! write gate when the row writes) before a command is built; commands come only from the typed direction (`Dir`).

/// NVMe Read opcode (NVM command set, admin-free data command).
pub const NVME_OPC_READ: u8 = 0x02;
/// Linux `NVME_URING_CMD_IO`: `_IOWR('N', 0x80, struct nvme_uring_cmd)` with the 72-byte struct.
pub const NVME_URING_CMD_IO: u32 = 0xC048_4E80;
/// Size of Linux `struct nvme_uring_cmd`.
pub const NVME_URING_CMD_LEN: usize = 72;
/// Largest transfer in logical blocks (NLB is a 16-bit zero-based field).
pub const MAX_NLB: u32 = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvmeRead {
    pub nsid: u32,
    pub slba: u64,
    /// Logical blocks, 1 to `MAX_NLB`. Encoded zero-based on the wire.
    pub nlb: u32,
    /// Logical block size in bytes, a power of two from 512 to 65536.
    pub block_bytes: u32,
}

/// Refuses a read that cannot be sent, with the reason. Pure: checked before any file or device is opened.
pub fn validate_read(r: &NvmeRead) -> Result<(), String> {
    if r.nsid == 0 || r.nsid == u32::MAX {
        return Err(format!("namespace id {} is not a usable namespace", r.nsid));
    }
    validate_blocks(r)
}

/// The block checks of `validate_read` without the namespace (a SCSI CDB carries none).
pub fn validate_blocks(r: &NvmeRead) -> Result<(), String> {
    if r.nlb == 0 || r.nlb > MAX_NLB {
        return Err(format!("transfer of {} blocks is outside 1 to {MAX_NLB}", r.nlb));
    }
    if !r.block_bytes.is_power_of_two() || !(512..=65_536).contains(&r.block_bytes) {
        return Err(format!("logical block size {} is not a power of two from 512 to 65536", r.block_bytes));
    }
    let bytes = u64::from(r.nlb) * u64::from(r.block_bytes);
    if bytes > u64::from(u32::MAX) {
        return Err(format!("transfer of {bytes} bytes is over the 4 GiB command limit"));
    }
    if r.slba.checked_add(u64::from(r.nlb)).is_none() {
        return Err("starting block plus transfer length overflows".into());
    }
    Ok(())
}

/// The NVMe command dwords for a read, as the spec lays them out: CDW0 opcode, CDW1 namespace, CDW10/11 starting
/// LBA low/high, CDW12 zero-based block count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadDwords {
    pub cdw0: u32,
    pub nsid: u32,
    pub cdw10: u32,
    pub cdw11: u32,
    pub cdw12: u32,
}

pub fn read_dwords(r: &NvmeRead) -> Result<ReadDwords, String> {
    validate_read(r)?;
    Ok(ReadDwords {
        cdw0: u32::from(NVME_OPC_READ),
        nsid: r.nsid,
        cdw10: (r.slba & 0xFFFF_FFFF) as u32,
        cdw11: (r.slba >> 32) as u32,
        cdw12: r.nlb - 1,
    })
}

/// The 72-byte Linux `struct nvme_uring_cmd` for a read into `addr`, little-endian, at the kernel's field offsets:
/// opcode@0, nsid@4, metadata@16, addr@24, metadata_len@32, data_len@36, cdw10@40 .. cdw15@60, timeout_ms@64.
pub fn uring_cmd_bytes(r: &NvmeRead, addr: u64, timeout_ms: u32) -> Result<[u8; NVME_URING_CMD_LEN], String> {
    let d = read_dwords(r)?;
    let mut b = [0u8; NVME_URING_CMD_LEN];
    let put32 = |b: &mut [u8; NVME_URING_CMD_LEN], at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    b[0] = NVME_OPC_READ;
    put32(&mut b, 4, d.nsid);
    b[24..32].copy_from_slice(&addr.to_le_bytes());
    put32(&mut b, 36, r.nlb * r.block_bytes);
    put32(&mut b, 40, d.cdw10);
    put32(&mut b, 44, d.cdw11);
    put32(&mut b, 48, d.cdw12);
    put32(&mut b, 64, timeout_ms);
    Ok(b)
}

/// The NVMe block device name for a namespace's generic character device: `nvme0n1` is `ng0n1`. None for anything
/// else (partitions, controllers, other names), so a wrong name never opens a different device.
pub fn ng_name_for_block(block: &str) -> Option<String> {
    let rest = block.strip_prefix("nvme")?;
    let (ctrl, ns) = rest.split_once('n')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    (digits(ctrl) && digits(ns)).then(|| format!("ng{ctrl}n{ns}"))
}

/// The Windows `STORAGE_PROTOCOL_COMMAND` header (`Command` at offset 80) followed by the 64-byte NVMe command, for a
/// read into a buffer of `buf_len` bytes. Not sent by the engine (StorNVMe passes only vendor-specific I/O opcodes
/// through IOCTL_STORAGE_PROTOCOL_COMMAND; the Windows route is SCSI READ(16)/WRITE(16)); kept with its layout tests.
pub fn windows_protocol_command_bytes(r: &NvmeRead, buf_len: u32, timeout_s: u32) -> Result<Vec<u8>, String> {
    let d = read_dwords(r)?;
    if buf_len != r.nlb * r.block_bytes {
        return Err(format!("buffer of {buf_len} bytes does not match {} blocks of {} bytes", r.nlb, r.block_bytes));
    }
    // Where `Command` starts in the crate struct (windows-0.57 `STORAGE_PROTOCOL_COMMAND`, offset 80).
    const COMMAND_OFFSET: usize = 80;
    // The struct's own size, which the `Length` field must carry: the 80-byte header plus the one-byte `Command` field,
    // padded to the struct's 4-byte alignment (84). Checked against `size_of` on Windows.
    const STRUCT_LEN: u32 = 84;
    const PROTOCOL_NVME: u32 = 3;
    const STRUCTURE_VERSION: u32 = 1;
    const COMMAND_LEN: u32 = 64;
    let mut b = vec![0u8; COMMAND_OFFSET + COMMAND_LEN as usize];
    let put = |b: &mut Vec<u8>, at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut b, 0, STRUCTURE_VERSION);
    put(&mut b, 4, STRUCT_LEN);
    put(&mut b, 8, PROTOCOL_NVME);
    put(&mut b, 24, COMMAND_LEN);
    put(&mut b, 36, buf_len);
    put(&mut b, 40, timeout_s);
    // Command dwords: CDW0 opcode, CDW1 nsid, CDW10..CDW12 at dword offsets 10, 11, 12 of the 64-byte command.
    put(&mut b, COMMAND_OFFSET, d.cdw0);
    put(&mut b, COMMAND_OFFSET + 4, d.nsid);
    put(&mut b, COMMAND_OFFSET + 40, d.cdw10);
    put(&mut b, COMMAND_OFFSET + 44, d.cdw11);
    put(&mut b, COMMAND_OFFSET + 48, d.cdw12);
    Ok(b)
}

/// What the engine needs to address a verified raw target: the namespace, its logical block size, and the largest
/// transfer the path takes in one command (the engine never splits a request).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtTarget {
    pub nsid: u32,
    pub block_bytes: u32,
    pub max_transfer: u32,
}

/// The engine a passthrough row records (`TestResult::engine`): the route this OS sends the commands by.
pub fn engine_label(lookaside: bool) -> &'static str {
    match (cfg!(windows), lookaside) {
        (true, false) => "scsi_passthrough",
        (true, true) => "lookaside+scsi_passthrough",
        (false, false) => "io_uring_cmd",
        (false, true) => "lookaside+io_uring_cmd",
    }
}

/// NVMe Write opcode (NVM command set).
pub const NVME_OPC_WRITE: u8 = 0x01;

/// Which way a passthrough request moves data. Commands are built only from this typed value, never from a raw opcode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Read,
    Write,
}

impl Dir {
    pub fn of(is_read: bool) -> Dir {
        if is_read { Dir::Read } else { Dir::Write }
    }
    pub fn nvme_opcode(self) -> u8 {
        match self {
            Dir::Read => NVME_OPC_READ,
            Dir::Write => NVME_OPC_WRITE,
        }
    }
}

/// The NVMe command for the engine's byte offset and length on namespace `nsid` with `block_bytes` logical blocks. A
/// misaligned offset or length is refused, never truncated.
pub fn request_at(nsid: u32, off: u64, len: u32, block_bytes: u32) -> Result<NvmeRead, String> {
    let r = block_range_at(off, len, block_bytes)?;
    let r = NvmeRead { nsid, ..r };
    validate_read(&r)?;
    Ok(r)
}

fn block_range_unchecked(off: u64, len: u32, block_bytes: u32) -> Result<NvmeRead, String> {
    let bb = u64::from(block_bytes);
    if bb == 0 || !block_bytes.is_power_of_two() {
        return Err(format!("logical block size {block_bytes} is not a power of two from 512 to 65536"));
    }
    if !off.is_multiple_of(bb) {
        return Err(format!("byte offset {off} is not a whole number of {block_bytes}-byte blocks"));
    }
    if len == 0 || u64::from(len) % bb != 0 {
        return Err(format!("length {len} is not a whole number of {block_bytes}-byte blocks"));
    }
    Ok(NvmeRead { nsid: 0, slba: off / bb, nlb: (u64::from(len) / bb) as u32, block_bytes })
}

/// The 72-byte `struct nvme_uring_cmd` for a read or write of `r` at `addr` (see `uring_cmd_bytes`); the direction sets
/// the opcode and nothing else.
pub fn uring_io_cmd_bytes(r: &NvmeRead, dir: Dir, addr: u64, timeout_ms: u32) -> Result<[u8; NVME_URING_CMD_LEN], String> {
    let mut b = uring_cmd_bytes(r, addr, timeout_ms)?;
    b[0] = dir.nvme_opcode();
    Ok(b)
}

/// What a `IORING_OP_URING_CMD` completion means for an NVMe I/O command (kernel `nvme_uring_cmd_io`): 0 is success
/// with the whole transfer, a negative value is an errno, a positive value is the NVMe completion status (kept raw).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmdResult {
    Done(u32),
    Errno(u32),
    NvmeStatus(u32),
}

pub fn uring_cmd_result(res: i32, len: u32) -> CmdResult {
    match res {
        0 => CmdResult::Done(len),
        r if r < 0 => CmdResult::Errno(r.unsigned_abs()),
        r => CmdResult::NvmeStatus(r as u32),
    }
}

// ---- Windows route: SCSI READ(16) / WRITE(16) through IOCTL_SCSI_PASS_THROUGH_DIRECT ----------------------------------
//
// StorNVMe translates SCSI READ(16) and WRITE(16) to NVM Read and Write (Microsoft Learn, "StorNVMe SCSI Translation
// Support"). The structures and codes below are from the Windows SDK 10.0.26100 headers (`shared/ntddscsi.h`,
// `shared/scsi.h`, `um/winioctl.h`), read 2026-12-01. Pure, so the bytes are tested on every OS; only `sys_windows`
// sends them.

/// `CTL_CODE(IOCTL_SCSI_BASE, 0x0405, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS)` (ntddscsi.h).
pub const IOCTL_SCSI_PASS_THROUGH_DIRECT: u32 = 0x0004_D014;
/// scsi.h `SCSIOP_READ16` / `SCSIOP_WRITE16`.
pub const SCSIOP_READ16: u8 = 0x88;
pub const SCSIOP_WRITE16: u8 = 0x8A;
/// ntddscsi.h `SCSI_IOCTL_DATA_OUT` / `SCSI_IOCTL_DATA_IN`.
pub const SCSI_IOCTL_DATA_OUT: u8 = 0;
pub const SCSI_IOCTL_DATA_IN: u8 = 1;
/// Sense bytes kept per request (fixed-format sense is 18 bytes; 32 leaves room for descriptor format).
pub const SENSE_LEN: usize = 32;
/// winioctl.h `STORAGE_BUS_TYPE::BusTypeNvme` (0x11).
pub const BUS_TYPE_NVME: u8 = 0x11;

impl Dir {
    pub fn scsi_opcode(self) -> u8 {
        match self {
            Dir::Read => SCSIOP_READ16,
            Dir::Write => SCSIOP_WRITE16,
        }
    }
}

/// Whether an IOCTL code demands a handle opened for both reading and writing (CTL_CODE access bits 14-15 = 3).
pub fn ioctl_needs_read_write_handle(code: u32) -> bool {
    (code >> 14) & 3 == 3
}

/// The 16-byte READ(16) / WRITE(16) CDB: byte 0 opcode, byte 1 flags (0: no FUA, no DPO), bytes 2-9 LBA big endian,
/// bytes 10-13 transfer length in blocks big endian, byte 14 group 0, byte 15 control 0 (SBC-4).
pub fn cdb16(r: &NvmeRead, dir: Dir) -> Result<[u8; 16], String> {
    validate_blocks(r)?;
    let mut c = [0u8; 16];
    c[0] = dir.scsi_opcode();
    c[2..10].copy_from_slice(&r.slba.to_be_bytes());
    c[10..14].copy_from_slice(&r.nlb.to_be_bytes());
    Ok(c)
}

/// ntddscsi.h `SCSI_PASS_THROUGH_DIRECT`, natural alignment. x64: size 56, DataBuffer @24, SenseInfoOffset @32, Cdb @36.
/// x86: size 44, DataBuffer @20, SenseInfoOffset @24, Cdb @28. Asserted per bitness in the tests.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ScsiPassThroughDirect {
    pub length: u16,
    pub scsi_status: u8,
    pub path_id: u8,
    pub target_id: u8,
    pub lun: u8,
    pub cdb_length: u8,
    pub sense_info_length: u8,
    pub data_in: u8,
    pub data_transfer_length: u32,
    pub time_out_value: u32,
    pub data_buffer: *mut core::ffi::c_void,
    pub sense_info_offset: u32,
    pub cdb: [u8; 16],
}

/// The IOCTL's in/out buffer: the SPTD with its sense area right after it (SenseInfoOffset points there). One per
/// request slot, alive until the request completes.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SptdWithSense {
    pub sptd: ScsiPassThroughDirect,
    pub sense: [u8; SENSE_LEN],
}

impl SptdWithSense {
    pub fn zeroed() -> SptdWithSense {
        SptdWithSense {
            sptd: ScsiPassThroughDirect { length: 0, scsi_status: 0, path_id: 0, target_id: 0, lun: 0, cdb_length: 0, sense_info_length: 0, data_in: 0, data_transfer_length: 0, time_out_value: 0, data_buffer: core::ptr::null_mut(), sense_info_offset: 0, cdb: [0; 16] },
            sense: [0; SENSE_LEN],
        }
    }

    /// The request for `r` moving data through `buf` (`r.nlb * r.block_bytes` bytes), with a timeout in seconds.
    pub fn build(r: &NvmeRead, dir: Dir, buf: *mut u8, timeout_s: u32) -> Result<SptdWithSense, String> {
        let cdb = cdb16(r, dir)?;
        if buf.is_null() {
            return Err("a pass-through request needs a data buffer".into());
        }
        if timeout_s == 0 {
            return Err("a pass-through request needs a timeout".into());
        }
        let mut p = SptdWithSense::zeroed();
        p.sptd.length = core::mem::size_of::<ScsiPassThroughDirect>() as u16;
        p.sptd.cdb_length = 16;
        p.sptd.sense_info_length = SENSE_LEN as u8;
        p.sptd.data_in = match dir {
            Dir::Read => SCSI_IOCTL_DATA_IN,
            Dir::Write => SCSI_IOCTL_DATA_OUT,
        };
        // validate_read bounds nlb * block_bytes to 4 GiB - 1, so the product fits.
        p.sptd.data_transfer_length = r.nlb * r.block_bytes;
        p.sptd.time_out_value = timeout_s;
        p.sptd.data_buffer = buf.cast();
        p.sptd.sense_info_offset = core::mem::offset_of!(SptdWithSense, sense) as u32;
        p.sptd.cdb = cdb;
        Ok(p)
    }
}

/// Sense data as returned, kept raw beside the decoded key, ASC and ASCQ (None where the bytes are not there).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sense {
    pub raw: Vec<u8>,
    pub response_code: u8,
    pub key: Option<u8>,
    pub asc: Option<u8>,
    pub ascq: Option<u8>,
}

/// Decodes fixed (70h/71h) or descriptor (72h/73h) sense from the first `valid` bytes of `buf` (SPC-5 4.4). Never panics;
/// an unknown format keeps the raw bytes only.
pub fn parse_sense(buf: &[u8], valid: usize) -> Sense {
    let raw = buf[..valid.min(buf.len())].to_vec();
    let at = |i: usize| raw.get(i).copied();
    let response_code = at(0).map_or(0, |b| b & 0x7F);
    let (key, asc, ascq) = match response_code {
        0x70 | 0x71 => (at(2).map(|b| b & 0x0F), at(12), at(13)),
        0x72 | 0x73 => (at(1).map(|b| b & 0x0F), at(2), at(3)),
        _ => (None, None, None),
    };
    Sense { raw, response_code, key, asc, ascq }
}

/// What the Windows submit path saw of its overlapped IOCTLs: a call that returns ERROR_IO_PENDING left the request
/// outstanding; a call that returns success finished inside the call (the driver did the work on the calling thread), so
/// that request was never in flight beside the next one. A port whose calls all finish inside the call runs at queue
/// depth 1 whatever depth was asked for (measured on an E18 through StorNVMe: QD32 = QD1 IOPS, latency x32).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IssueStats {
    pub calls: u64,
    pub pending: u64,
    pub done_in_call: u64,
    pub call_ns: u64,
}

impl IssueStats {
    /// One accepted IOCTL: `pending` is whether it returned ERROR_IO_PENDING, `call_ns` how long the call took.
    pub fn note(&mut self, pending: bool, call_ns: u64) {
        self.calls += 1;
        self.call_ns = self.call_ns.saturating_add(call_ns);
        if pending {
            self.pending += 1;
        } else {
            self.done_in_call += 1;
        }
    }

    /// A plain reason when a run asked for more than one request in flight and (almost) none was ever left pending.
    pub fn verdict(&self, queue_depth: u32) -> Option<String> {
        if queue_depth <= 1 || self.calls == 0 || self.pending * 20 > self.calls {
            return None;
        }
        Some(format!(
            "Windows completed {} of {} pass-through IOCTLs inside the call, so requests did not overlap: the real queue depth was 1, not {queue_depth}. Latency and IOPS at depth above 1 describe a serialized path; use more threads or the native engine to measure depth.",
            self.done_in_call, self.calls
        ))
    }
}

/// The note for a Windows passthrough row that ran more than one request in flight (threads x queue depth above 1).
/// Pure so it can be tested on any platform. `None` at depth 1.
pub fn windows_serialized_note(threads: u32, queue_depth: u32) -> Option<String> {
    if threads.saturating_mul(queue_depth) <= 1 {
        return None;
    }
    Some("Windows SCSI pass-through serializes these commands: on a test NVMe drive it held about 30k IOPS at about 1 ms whatever the thread and queue split (1x32, 4x8, 32x1), against 280k with the native engine. IOPS and latency here are a limit of the Windows pass-through path, not of the drive or MapIO; use the native engine to measure the drive at depth.".to_string())
}

/// Whether a pass-through row carries `passthrough_not_overlapped`: Windows with more than one outstanding I/O in total
/// (threads x qd above 1), whatever the measured overlap. The Windows SCSI path runs one I/O at a time (about 30k IOPS
/// whatever the split: 1x32, 4x8 and 32x1 alike), so the total in flight is what the drive does not see overlapped.
/// Linux io_uring_cmd overlaps its requests and is never flagged. Pure, so the rule is tested on any platform.
pub fn passthrough_not_overlapped(windows: bool, threads: u32, qd: u32) -> bool {
    windows && threads.saturating_mul(qd) > 1
}

/// How a finished pass-through request ended: the IOCTL's NTSTATUS (OVERLAPPED.Internal), then the SCSI status, then the
/// bytes the driver says it moved. Sense is decoded into the message when the status is not GOOD.
pub fn sptd_outcome(ntstatus: u32, p: &SptdWithSense, want: u32) -> Result<(), String> {
    if (ntstatus as i32) < 0 {
        return Err(format!("Windows status 0x{ntstatus:08X}"));
    }
    if p.sptd.scsi_status != 0 {
        let s = parse_sense(&p.sense, usize::from(p.sptd.sense_info_length));
        let hex = |v: Option<u8>| v.map_or("unknown".to_string(), |b| format!("0x{b:02X}"));
        let raw: String = s.raw.iter().map(|b| format!("{b:02x}")).collect();
        return Err(format!(
            "SCSI status 0x{:02X}, sense key {} ASC {} ASCQ {} (sense bytes {raw})",
            p.sptd.scsi_status,
            hex(s.key),
            hex(s.asc),
            hex(s.ascq)
        ));
    }
    if p.sptd.data_transfer_length != want {
        return Err(format!("short transfer: {} of {want} bytes", p.sptd.data_transfer_length));
    }
    Ok(())
}

/// STORAGE_ADAPTER_DESCRIPTOR facts the engine needs (winioctl.h): MaximumTransferLength @8, AlignmentMask @16, BusType @24.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdapterFacts {
    pub max_transfer: u32,
    pub alignment_mask: u32,
    pub bus_type: u8,
}

/// Reads the adapter descriptor from the first `got` bytes the IOCTL returned; a short answer is an error.
pub fn parse_adapter_descriptor(buf: &[u8], got: usize) -> Result<AdapterFacts, String> {
    let b = &buf[..got.min(buf.len())];
    if b.len() < 25 {
        return Err(format!("the adapter descriptor is {} bytes, too short to hold the bus type", b.len()));
    }
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    Ok(AdapterFacts { max_transfer: u32_at(8), alignment_mask: u32_at(16), bus_type: b[24] })
}

/// The Windows passthrough facts for a verified raw disk from its adapter descriptor: the disk must sit on the NVMe bus
/// (a USB bridge, SATA or virtual disk is refused), every block size must fit the adapter's maximum transfer, and the
/// engine's 4096-byte buffer alignment must meet the adapter's alignment mask. The disk handle addresses one namespace,
/// so `nsid` is 0 (not sent: a SCSI CDB carries no namespace id).
pub fn windows_target_facts(a: &AdapterFacts, logical: u32, max_bs: u64, buffer_align: usize) -> Result<PtTarget, String> {
    if a.bus_type != BUS_TYPE_NVME {
        return Err(format!("the disk is on bus type {} (STORAGE_BUS_TYPE), not NVMe (17); the passthrough engine needs an NVMe disk", a.bus_type));
    }
    validate_blocks(&NvmeRead { nsid: 0, slba: 0, nlb: 1, block_bytes: logical })?;
    if a.max_transfer == 0 {
        return Err("the adapter reported no maximum transfer length".into());
    }
    if max_bs > u64::from(a.max_transfer) {
        return Err(format!("block size {max_bs} is over the adapter's maximum transfer of {} bytes; passthrough requests are not split", a.max_transfer));
    }
    if buffer_align == 0 || (a.alignment_mask as usize) >= buffer_align {
        return Err(format!("the adapter's align mask 0x{:X} is not met by the engine's {buffer_align}-byte buffer alignment", a.alignment_mask));
    }
    Ok(PtTarget { nsid: 0, block_bytes: logical, max_transfer: a.max_transfer })
}

/// The byte offset and length as a starting block and block count of `block_bytes`; refused when not whole blocks or
/// outside the command limits (no namespace involved: the Windows route addresses the disk).
pub fn block_range_at(off: u64, len: u32, block_bytes: u32) -> Result<NvmeRead, String> {
    let r = block_range_unchecked(off, len, block_bytes)?;
    validate_blocks(&r)?;
    Ok(r)
}

/// The data buffer must meet the adapter's alignment mask and the transfer must fit its maximum (pass-through is not
/// split by the driver).
pub fn check_adapter_buffer(addr: usize, len: u32, a: &AdapterFacts) -> Result<(), String> {
    if a.max_transfer == 0 {
        return Err("the adapter reported no maximum transfer length".into());
    }
    if len > a.max_transfer {
        return Err(format!("{len} bytes is over the adapter's maximum transfer of {} bytes", a.max_transfer));
    }
    if addr & a.alignment_mask as usize != 0 {
        return Err(format!("the buffer at 0x{addr:X} does not meet the adapter's align mask 0x{:X}", a.alignment_mask));
    }
    Ok(())
}

#[cfg(unix)]
pub mod linux {
    use super::*;
    use io_uring::{cqueue, opcode, squeue, types, IoUring};
    use std::os::unix::io::{AsRawFd, RawFd};
    use std::path::Path;

    /// The passthrough ring: 128-byte submission entries and 32-byte completion entries. The kernel refuses an NVMe
    /// `uring_cmd` on any other ring with EOPNOTSUPP (`nvme_uring_cmd_checks`, drivers/nvme/host/ioctl.c, read on
    /// at torvalds/linux master).
    pub type PtRing = IoUring<squeue::Entry128, cqueue::Entry32>;

    /// Timeout the driver applies to one passthrough command (`nvme_uring_cmd.timeout_ms`).
    pub const CMD_TIMEOUT_MS: u32 = 30_000;

    /// Linux `NVME_IOCTL_ID`: `_IO('N', 0x40)`. Answered by the driver from its own namespace record (no device command).
    pub const NVME_IOCTL_ID: libc::c_ulong = 0x4E40;

    /// Builds a passthrough ring for `qd` requests in flight (the file engine's entry sizing).
    /// Prefers `SINGLE_ISSUER | DEFER_TASKRUN` (matching `RealUring` in `sys_unix.rs`) when supported by the kernel,
    /// since `PtUring` is constructed lazily on the worker thread.
    pub fn build_ring(qd: usize) -> Option<PtRing> {
        let (sq, cq) = crate::bench::sys::ring_entries_for_qd(qd);
        if let Ok(r) = IoUring::<squeue::Entry128, cqueue::Entry32>::builder()
            .setup_single_issuer()
            .setup_defer_taskrun()
            .setup_cqsize(cq)
            .build(sq)
        {
            return Some(r);
        }
        if let Ok(r) = IoUring::<squeue::Entry128, cqueue::Entry32>::builder()
            .setup_single_issuer()
            .setup_cqsize(cq)
            .build(sq)
        {
            return Some(r);
        }
        IoUring::<squeue::Entry128, cqueue::Entry32>::builder().setup_cqsize(cq).build(sq).ok()
    }

    /// What the running kernel offers the passthrough engine: the `IORING_OP_URING_CMD` opcode and rings with big entries.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct KernelSupport {
        pub uring_cmd: bool,
        pub big_entries: bool,
    }

    /// Probes the running kernel (a ring is created and closed; no file or device is touched).
    pub fn kernel_support() -> KernelSupport {
        let uring_cmd = IoUring::new(8).ok().is_some_and(|ring: IoUring| {
            let mut probe = io_uring::Probe::new();
            ring.submitter().register_probe(&mut probe).is_ok() && probe.is_supported(opcode::UringCmd80::CODE)
        });
        KernelSupport { uring_cmd, big_entries: build_ring(8).is_some() }
    }

    /// One sysfs attribute of `block` as a number; None when it is missing or not a number (unknown, never zero).
    fn sys_num(sys_block: &Path, block: &str, attr: &str) -> Option<u64> {
        std::fs::read_to_string(sys_block.join(block).join(attr)).ok()?.trim().parse().ok()
    }

    /// The passthrough facts for NVMe namespace block device `block`, from `sys_block` (`/sys/block`) and `dev_root`
    /// (`/dev`). Refuses: a name that is not an NVMe namespace, a kernel without `uring_cmd` or big ring entries, a
    /// missing or non-character `/dev/ngXnY`, an unreadable namespace id, a namespace with metadata (or metadata that
    /// cannot be read: the kernel sends no metadata pointer), a command set other than NVM, and a block size above the
    /// device's hardware transfer limit (`queue/max_hw_sectors_kb`; passthrough is not split).
    pub fn target_facts(sys_block: &Path, dev_root: &Path, block: &str, logical: u32, max_bs: u64, k: KernelSupport, is_char_dev: &dyn Fn(&Path) -> bool) -> Result<PtTarget, String> {
        let ng = ng_name_for_block(block).ok_or_else(|| format!("{block} is not an NVMe namespace block device (the passthrough engine needs /dev/nvmeXnY)"))?;
        if !k.uring_cmd {
            return Err("this kernel has no io_uring uring_cmd opcode (IORING_OP_URING_CMD; NVMe passthrough needs Linux 5.19 or later)".into());
        }
        if !k.big_entries {
            return Err("this kernel cannot build an io_uring with 128-byte SQEs and 32-byte CQEs, which NVMe passthrough needs".into());
        }
        let ng_path = dev_root.join(&ng);
        if !ng_path.exists() {
            return Err(format!("{} is missing (the kernel exposes no NVMe generic character device for {block})", ng_path.display()));
        }
        if !is_char_dev(&ng_path) {
            return Err(format!("{} is not a character device", ng_path.display()));
        }
        let nsid = namespace_id_of(sys_block, block)?;
        match sys_num(sys_block, block, "metadata_bytes") {
            Some(0) => {}
            Some(ms) => return Err(format!("{block} is formatted with {ms} metadata bytes per block; the engine sends no metadata buffer, so it is refused")),
            None => return Err(format!("the metadata size of {block} could not be read (sysfs metadata_bytes); unknown is refused, not taken as none")),
        }
        match sys_num(sys_block, block, "csi") {
            Some(0) => {}
            Some(csi) => return Err(format!("{block} uses command set {csi}, not the NVM command set (0)")),
            None => return Err(format!("the command set of {block} could not be read (sysfs csi)")),
        }
        let max_transfer = sys_num(sys_block, block, "queue/max_hw_sectors_kb")
            .and_then(|kb| u32::try_from(kb.saturating_mul(1024)).ok())
            .ok_or_else(|| format!("the hardware transfer limit of {block} could not be read (queue/max_hw_sectors_kb)"))?;
        if max_bs > u64::from(max_transfer) {
            return Err(format!("block size {max_bs} is over {block}'s hardware transfer limit of {max_transfer} bytes (queue/max_hw_sectors_kb); passthrough requests are not split"));
        }
        let t = PtTarget { nsid, block_bytes: logical, max_transfer };
        validate_target(&t)?;
        Ok(t)
    }

    /// Queues one NVMe Read or Write (`IORING_OP_URING_CMD`, `NVME_URING_CMD_IO`) on character device `ng_fd`. Nothing is
    /// sent until the ring is submitted.
    ///
    /// # Safety
    /// `buf` must be valid for `nlb * block_bytes` bytes (writable for a read) until the completion is reaped.
    pub unsafe fn queue_io(ring: &mut PtRing, ng_fd: RawFd, r: &NvmeRead, dir: Dir, buf: *mut u8, timeout_ms: u32, user_data: u64) -> Result<(), String> {
        let cmd = uring_io_cmd_bytes(r, dir, buf as u64, timeout_ms)?;
        let entry = opcode::UringCmd80::new(types::Fd(ng_fd), NVME_URING_CMD_IO).cmd(cmd_80(&cmd)).build().user_data(user_data);
        // SAFETY: the caller's contract covers the buffer; `ng_fd` is an open character device owned by the caller.
        unsafe { ring.submission().push(&entry) }.map_err(|_| "io_uring submission queue is full".to_string())
    }

    fn cmd_80(cmd: &[u8; NVME_URING_CMD_LEN]) -> [u8; 80] {
        let mut out = [0u8; 80];
        out[..NVME_URING_CMD_LEN].copy_from_slice(cmd);
        out
    }

    /// Refuses a target that cannot address anything (checked before any device is looked up).
    pub fn validate_target(t: &PtTarget) -> Result<(), String> {
        validate_read(&NvmeRead { nsid: t.nsid, slba: 0, nlb: 1, block_bytes: t.block_bytes })?;
        if t.max_transfer < t.block_bytes {
            return Err(format!("the transfer limit {} is below one {}-byte block", t.max_transfer, t.block_bytes));
        }
        Ok(())
    }

    /// The raw gate for a passthrough worker: the target is validated, the namespace's block device is opened through
    /// the existing verified physical open (serial checked before and on the live fd, write gate for writes), the
    /// namespace id is bound to that block device, then its character device is opened (read-write only when the row
    /// writes) and checked to be that namespace (`NVME_IOCTL_ID`). Returns both; the block handle keeps the identity held.
    pub fn open_passthrough(disk_number: u32, expect_serial: &str, t: &PtTarget, write: bool) -> Result<(std::fs::File, std::fs::File), String> {
        validate_target(t)?;
        let block_path = crate::bench::sys::physical_dev_path(disk_number, expect_serial)?;
        let block_name = block_path.file_name().and_then(|n| n.to_str()).ok_or("the block device has no name")?.to_string();
        check_nsid(t.nsid, &block_name, Path::new("/sys/block"))?;
        let gate = crate::bench::sys::open_physical_sync(disk_number, write, true, false, false, expect_serial).map_err(|e| format!("raw gate refused: {e}"))?;
        let ng = open_ng(&block_name, write)?;
        if !ng.metadata().map(|m| std::os::unix::fs::FileTypeExt::is_char_device(&m.file_type())).unwrap_or(false) {
            return Err(format!("the passthrough device for {block_name} is not a character device"));
        }
        // SAFETY: `ng` is an open fd for the call; NVME_IOCTL_ID takes no argument and returns the namespace id.
        let id = unsafe { libc::ioctl(ng.as_raw_fd(), NVME_IOCTL_ID as _) };
        if id < 0 || id as u32 != t.nsid {
            return Err(format!("the passthrough device for {block_name} answers namespace {id}, not {}; refused", t.nsid));
        }
        Ok((gate, ng))
    }

    /// The namespace id the kernel reports for block device `block`: the `nsid` attribute under `sys_block`
    /// (`/sys/block` at run time).
    pub fn namespace_id_of(sys_block: &Path, block: &str) -> Result<u32, String> {
        let path = sys_block.join(block).join("nsid");
        let text = std::fs::read_to_string(&path).map_err(|e| format!("could not read the namespace id of {block} at {}: {e}", path.display()))?;
        text.trim().parse::<u32>().map_err(|_| format!("the namespace id of {block} is not a number: {:?}", text.trim()))
    }

    /// Refuses a namespace id other than the verified block device `block`'s.
    pub fn check_nsid(nsid: u32, block: &str, sys_block: &Path) -> Result<(), String> {
        let actual = namespace_id_of(sys_block, block)?;
        if actual != nsid {
            return Err(format!("the read names namespace {nsid} but {block} is namespace {actual}; refused before the character device is opened"));
        }
        Ok(())
    }

    /// Refuses a read that names a different namespace from the verified block device `block`.
    pub fn check_namespace(read: &NvmeRead, block: &str, sys_block: &Path) -> Result<(), String> {
        check_nsid(read.nsid, block, sys_block)
    }

    /// Opens the character device for namespace `block` (e.g. `nvme0n1`), read-only unless the row writes. Callers use
    /// `open_passthrough`, which runs the raw gate first.
    pub fn open_ng(block: &str, write: bool) -> Result<std::fs::File, String> {
        let ng = ng_name_for_block(block).ok_or_else(|| format!("{block} is not an NVMe namespace block device"))?;
        std::fs::OpenOptions::new().read(true).write(write).open(format!("/dev/{ng}")).map_err(|e| format!("could not open /dev/{ng}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_serialized_note_is_none_only_at_one_request_in_flight() {
        assert!(windows_serialized_note(1, 1).is_none());
        assert!(windows_serialized_note(0, 0).is_none());
        for (t, q) in [(1, 32), (4, 8), (32, 1)] {
            let note = windows_serialized_note(t, q).unwrap_or_else(|| panic!("{t}x{q} should carry the note"));
            assert!(note.contains("not of the drive or MapIO"), "{t}x{q}: {note}");
        }
    }

    #[test]
    fn windows_passthrough_with_more_than_one_outstanding_io_is_not_overlapped_and_linux_is_not() {
        // the owner, 2026-12-15: the rule counts the total outstanding I/O (threads x qd), since 32 threads at QD1 serialize too.
        for (t, q) in [(32, 1), (1, 8), (4, 4)] {
            assert!(passthrough_not_overlapped(true, t, q), "Windows {t}x{q} must be flagged");
        }
        assert!(!passthrough_not_overlapped(true, 1, 1), "Windows 1x1 has one I/O in flight, so nothing is flagged");
        // io_uring_cmd on Linux overlaps its requests: no split is flagged there.
        for (t, q) in [(1, 1), (32, 1), (1, 8), (4, 4)] {
            assert!(!passthrough_not_overlapped(false, t, q), "Linux {t}x{q} must not be flagged");
        }
    }

    fn read(nsid: u32, slba: u64, nlb: u32) -> NvmeRead {
        NvmeRead { nsid, slba, nlb, block_bytes: 4096 }
    }

    #[test]
    fn refuses_bad_reads_before_anything_is_built() {
        assert!(validate_read(&read(0, 0, 1)).unwrap_err().contains("namespace"));
        assert!(validate_read(&read(u32::MAX, 0, 1)).unwrap_err().contains("namespace"));
        assert!(validate_read(&read(1, 0, 0)).unwrap_err().contains("outside 1 to 65536"));
        assert!(validate_read(&read(1, 0, MAX_NLB + 1)).unwrap_err().contains("outside 1 to 65536"));
        let odd = NvmeRead { nsid: 1, slba: 0, nlb: 1, block_bytes: 3000 };
        assert!(validate_read(&odd).unwrap_err().contains("power of two"));
        let huge = NvmeRead { nsid: 1, slba: 0, nlb: 65_536, block_bytes: 65_536 };
        assert!(validate_read(&huge).unwrap_err().contains("4 GiB"));
        let wrap = NvmeRead { nsid: 1, slba: u64::MAX, nlb: 2, block_bytes: 512 };
        assert!(validate_read(&wrap).unwrap_err().contains("overflows"));
        assert!(validate_read(&read(1, 0, 8)).is_ok());
    }

    #[test]
    fn splits_the_lba_and_zero_bases_the_block_count() {
        let d = read_dwords(&NvmeRead { nsid: 3, slba: 0x1_2345_6789, nlb: 8, block_bytes: 512 }).unwrap();
        assert_eq!(d.cdw0, 0x02, "read opcode");
        assert_eq!(d.nsid, 3);
        assert_eq!(d.cdw10, 0x2345_6789, "low 32 bits of the LBA");
        assert_eq!(d.cdw11, 0x1, "high 32 bits of the LBA");
        assert_eq!(d.cdw12, 7, "NLB is zero-based: 8 blocks encode as 7");
    }

    #[test]
    fn linux_uring_cmd_bytes_sit_at_the_kernel_offsets() {
        let b = uring_cmd_bytes(&NvmeRead { nsid: 1, slba: 0x10, nlb: 4, block_bytes: 4096 }, 0xDEAD_BEEF_0000, 2_000).unwrap();
        assert_eq!(b.len(), NVME_URING_CMD_LEN);
        assert_eq!(b[0], 0x02);
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()), 1, "nsid");
        assert_eq!(u64::from_le_bytes(b[24..32].try_into().unwrap()), 0xDEAD_BEEF_0000, "addr");
        assert_eq!(u32::from_le_bytes(b[36..40].try_into().unwrap()), 16_384, "data_len in bytes");
        assert_eq!(u32::from_le_bytes(b[40..44].try_into().unwrap()), 0x10, "cdw10 = slba low");
        assert_eq!(u32::from_le_bytes(b[48..52].try_into().unwrap()), 3, "cdw12 = nlb - 1");
        assert_eq!(u32::from_le_bytes(b[64..68].try_into().unwrap()), 2_000, "timeout_ms");
        assert_eq!(NVME_URING_CMD_IO, 0xC048_4E80, "_IOWR('N', 0x80, 72 bytes)");
    }

    /// The read's namespace must be the one the verified block device is. The check reads the
    /// kernel's `nsid` for that block device (fixture tree here, the real `/sys/block` at run time).
    #[cfg(unix)]
    #[test]
    fn a_read_for_another_namespace_is_refused_by_the_block_devices_nsid() {
        let Some(base) = crate::bench::scratch_dir("mapio-nsid-bind") else { return };
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("nvme0n1")).unwrap();
        std::fs::write(base.join("nvme0n1").join("nsid"), "2\n").unwrap();
        assert!(linux::check_namespace(&read(2, 0, 8), "nvme0n1", &base).is_ok(), "the read names the namespace the block device is");
        let err = linux::check_namespace(&read(1, 0, 8), "nvme0n1", &base).unwrap_err();
        assert!(err.contains("namespace 1") && err.contains("namespace 2"), "the refusal names both: {err}");
        std::fs::write(base.join("nvme0n1").join("nsid"), "not a number").unwrap();
        assert!(linux::check_namespace(&read(2, 0, 8), "nvme0n1", &base).is_err(), "an unreadable nsid is refused, not guessed");
        std::fs::remove_file(base.join("nvme0n1").join("nsid")).unwrap();
        assert!(linux::check_namespace(&read(2, 0, 8), "nvme0n1", &base).is_err(), "a missing nsid is refused");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The read is validated before the raw gate or the character device is opened, so a bad read
    /// reports its own reason (no device is looked up, and no device is opened).
    #[cfg(unix)]
    #[test]
    fn an_invalid_read_is_refused_before_any_device_is_opened() {
        let bad = PtTarget { nsid: 0, block_bytes: 4096, max_transfer: 1 << 20 };
        let err = linux::open_passthrough(4_000_000, "no-such-serial", &bad, false).unwrap_err();
        assert!(err.contains("namespace id 0"), "the target's own refusal comes first: {err}");
        let small = PtTarget { nsid: 1, block_bytes: 4096, max_transfer: 512 };
        assert!(linux::open_passthrough(4_000_000, "no-such-serial", &small, true).unwrap_err().contains("transfer limit"));
    }

    /// A fixture `/sys/block/<name>` and `/dev` with the attributes the passthrough engine reads.
    #[cfg(unix)]
    fn fixture_sysfs(tag: &str, attrs: &[(&str, &str)], ng: bool) -> Option<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf)> {
        let base = crate::bench::scratch_dir(tag)?;
        let _ = std::fs::remove_dir_all(&base);
        let (sys, dev) = (base.join("sys-block"), base.join("dev"));
        std::fs::create_dir_all(sys.join("nvme0n1").join("queue")).unwrap();
        std::fs::create_dir_all(&dev).unwrap();
        for (k, v) in attrs {
            std::fs::write(sys.join("nvme0n1").join(k), v).unwrap();
        }
        if ng {
            std::fs::write(dev.join("ng0n1"), b"").unwrap();
        }
        Some((base, sys, dev))
    }

    #[cfg(unix)]
    const GOOD_ATTRS: [(&str, &str); 4] = [("nsid", "1\n"), ("metadata_bytes", "0\n"), ("csi", "0\n"), ("queue/max_hw_sectors_kb", "512\n")];
    #[cfg(unix)]
    const FULL_KERNEL: linux::KernelSupport = linux::KernelSupport { uring_cmd: true, big_entries: true };

    #[cfg(unix)]
    #[test]
    fn target_facts_come_from_sysfs_for_an_nvme_namespace_with_no_metadata() {
        let Some((base, sys, dev)) = fixture_sysfs("pt-facts-ok", &GOOD_ATTRS, true) else { return };
        let chr = |_: &std::path::Path| true;
        let t = linux::target_facts(&sys, &dev, "nvme0n1", 4096, 128 << 10, FULL_KERNEL, &chr).unwrap();
        assert_eq!(t, PtTarget { nsid: 1, block_bytes: 4096, max_transfer: 512 << 10 });
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn target_facts_refuse_every_unusable_target_with_its_reason() {
        let chr = |_: &std::path::Path| true;
        let Some((base, sys, dev)) = fixture_sysfs("pt-facts-bad", &GOOD_ATTRS, true) else { return };
        let facts = |block: &str, bs: u64, k: linux::KernelSupport, c: &dyn Fn(&std::path::Path) -> bool| linux::target_facts(&sys, &dev, block, 4096, bs, k, c);
        assert!(facts("sda", 4096, FULL_KERNEL, &chr).unwrap_err().contains("not an NVMe namespace"));
        assert!(facts("nvme0n1p1", 4096, FULL_KERNEL, &chr).unwrap_err().contains("not an NVMe namespace"), "a partition is refused");
        assert!(facts("nvme0n1", 4096, linux::KernelSupport { uring_cmd: false, big_entries: true }, &chr).unwrap_err().contains("uring_cmd"));
        assert!(facts("nvme0n1", 4096, linux::KernelSupport { uring_cmd: true, big_entries: false }, &chr).unwrap_err().contains("128-byte"));
        assert!(facts("nvme0n1", 4096, FULL_KERNEL, &|_: &std::path::Path| false).unwrap_err().contains("character device"), "a regular file is not the ng device");
        assert!(facts("nvme0n1", 1 << 20, FULL_KERNEL, &chr).unwrap_err().contains("max_hw_sectors_kb"), "a block size over the hardware limit");
        std::fs::remove_file(dev.join("ng0n1")).unwrap();
        assert!(facts("nvme0n1", 4096, FULL_KERNEL, &chr).unwrap_err().contains("/ng0n1"), "a missing ng device is named");
        let _ = std::fs::remove_dir_all(&base);
        for (attr, value, why) in [("metadata_bytes", "8\n", "metadata"), ("csi", "2\n", "command set"), ("nsid", "x\n", "namespace id")] {
            let attrs: Vec<(&str, &str)> = GOOD_ATTRS.iter().map(|&(k, v)| if k == attr { (k, value) } else { (k, v) }).collect();
            let Some((base, sys, dev)) = fixture_sysfs("pt-facts-attr", &attrs, true) else { return };
            let e = linux::target_facts(&sys, &dev, "nvme0n1", 4096, 4096, FULL_KERNEL, &chr).unwrap_err();
            assert!(e.contains(why), "{attr}={value:?}: {e}");
            let _ = std::fs::remove_dir_all(&base);
        }
        for missing in ["metadata_bytes", "csi", "queue/max_hw_sectors_kb"] {
            let attrs: Vec<(&str, &str)> = GOOD_ATTRS.iter().copied().filter(|&(k, _)| k != missing).collect();
            let Some((base, sys, dev)) = fixture_sysfs("pt-facts-missing", &attrs, true) else { return };
            assert!(linux::target_facts(&sys, &dev, "nvme0n1", 4096, 4096, FULL_KERNEL, &chr).is_err(), "unknown {missing} is refused, never read as 0");
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_passthrough_ring_has_the_big_entries_the_kernel_demands() {
        use io_uring::{cqueue::EntryMarker as C, squeue::EntryMarker as S};
        assert_eq!(<io_uring::squeue::Entry128 as S>::BUILD_FLAGS, 1 << 10, "IORING_SETUP_SQE128");
        assert_eq!(<io_uring::cqueue::Entry32 as C>::BUILD_FLAGS, 1 << 11, "IORING_SETUP_CQE32");
        let k = linux::kernel_support();
        if k.big_entries {
            let _: linux::PtRing = linux::build_ring(4).expect("the probe said big rings build");
        }
    }

    #[test]
    fn only_nvme_namespace_block_names_map_to_their_character_device() {
        assert_eq!(ng_name_for_block("nvme0n1").as_deref(), Some("ng0n1"));
        assert_eq!(ng_name_for_block("nvme12n3").as_deref(), Some("ng12n3"));
        assert_eq!(ng_name_for_block("nvme0n1p1"), None, "a partition is not a namespace");
        assert_eq!(ng_name_for_block("sda"), None);
        assert_eq!(ng_name_for_block("nvme0"), None, "a controller is not a namespace");
        assert_eq!(ng_name_for_block("nvmeXn1"), None);
    }

    #[test]
    fn windows_command_block_has_the_documented_header_and_nvme_dwords() {
        let r = NvmeRead { nsid: 2, slba: 0x40, nlb: 2, block_bytes: 512 };
        let b = windows_protocol_command_bytes(&r, 1024, 30).unwrap();
        assert_eq!(b.len(), 80 + 64);
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()), 84, "Length is sizeof(STORAGE_PROTOCOL_COMMAND), not the Command offset");
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()), 3, "ProtocolType NVMe");
        assert_eq!(u32::from_le_bytes(b[24..28].try_into().unwrap()), 64, "CommandLength");
        assert_eq!(u32::from_le_bytes(b[36..40].try_into().unwrap()), 1024, "DataFromDeviceTransferLength");
        assert_eq!(u32::from_le_bytes(b[80..84].try_into().unwrap()), 0x02, "CDW0 opcode at the Command offset");
        assert_eq!(u32::from_le_bytes(b[120..124].try_into().unwrap()), 0x40, "CDW10 is dword 10 of the command");
        assert_eq!(u32::from_le_bytes(b[128..132].try_into().unwrap()), 1, "CDW12 zero-based");
        assert!(windows_protocol_command_bytes(&r, 999, 30).is_err(), "a mismatched buffer is refused");
    }

    #[cfg(windows)]
    #[test]
    fn windows_command_header_matches_the_crate_struct_layout() {
        use windows::Win32::System::Ioctl::STORAGE_PROTOCOL_COMMAND;
        assert_eq!(std::mem::offset_of!(STORAGE_PROTOCOL_COMMAND, Command), 80, "Command follows the 80-byte header");
        assert_eq!(std::mem::offset_of!(STORAGE_PROTOCOL_COMMAND, DataFromDeviceTransferLength), 36);
        assert_eq!(std::mem::offset_of!(STORAGE_PROTOCOL_COMMAND, CommandLength), 24);
        // The encoder's Length field must be the struct's own size, checked against the crate here.
        let r = NvmeRead { nsid: 2, slba: 0x40, nlb: 2, block_bytes: 512 };
        let b = windows_protocol_command_bytes(&r, 1024, 30).unwrap();
        assert_eq!(std::mem::size_of::<STORAGE_PROTOCOL_COMMAND>(), 84, "the crate struct, Command included, is 84 bytes");
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize, std::mem::size_of::<STORAGE_PROTOCOL_COMMAND>(), "Length matches the struct");
    }

    #[cfg(unix)]
    #[test]
    fn a_passthrough_on_a_regular_file_fails_cleanly_without_touching_a_device() {
        // A fixture file in the test root is not a character device: the kernel must refuse the command with an error
        // completion, never succeed, panic or hang. This proves the submit plumbing without any NVMe device.
        let dir = match crate::bench::scratch_dir("nvme-passthrough") {
            Some(d) => d,
            None => return,
        };
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("nvme-passthrough-fixture.bin");
        std::fs::write(&path, vec![0u8; 8192]).unwrap();
        let f = std::fs::File::open(&path).unwrap();
        let mut ring = linux::build_ring(4).expect("sqe128 and cqe32 ring");
        let mut buf = vec![0u8; 4096];
        let r = NvmeRead { nsid: 1, slba: 0, nlb: 1, block_bytes: 4096 };
        unsafe { linux::queue_io(&mut ring, std::os::unix::io::AsRawFd::as_raw_fd(&f), &r, Dir::Read, buf.as_mut_ptr(), 1_000, 7) }.unwrap();
        ring.submit_and_wait(1).expect("enter");
        let cqe = ring.completion().next().expect("one completion");
        assert_eq!(cqe.user_data(), 7);
        assert!(cqe.result() < 0, "a regular file is not an NVMe character device: {}", cqe.result());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn windows_facts_need_the_nvme_bus_a_big_enough_transfer_and_a_met_alignment() {
        let nvme = AdapterFacts { max_transfer: 128 << 10, alignment_mask: 3, bus_type: BUS_TYPE_NVME };
        assert_eq!(windows_target_facts(&nvme, 512, 128 << 10, 4096).unwrap(), PtTarget { nsid: 0, block_bytes: 512, max_transfer: 128 << 10 });
        let usb = AdapterFacts { bus_type: 7, ..nvme };
        assert!(windows_target_facts(&usb, 512, 4096, 4096).unwrap_err().contains("bus type 7"), "a USB bridge is refused");
        assert!(windows_target_facts(&nvme, 512, 256 << 10, 4096).unwrap_err().contains("maximum transfer"), "a block size over the adapter limit");
        let strict = AdapterFacts { alignment_mask: 0x1FFF, ..nvme };
        assert!(windows_target_facts(&strict, 512, 4096, 4096).unwrap_err().contains("align"), "an 8 KiB mask is not met by 4 KiB buffers");
        let unknown = AdapterFacts { max_transfer: 0, ..nvme };
        assert!(windows_target_facts(&unknown, 512, 4096, 4096).is_err(), "an unknown transfer limit is refused");
        assert!(windows_target_facts(&nvme, 1000, 4096, 4096).unwrap_err().contains("power of two"), "an odd logical block size");
    }

    #[test]
    fn a_block_range_needs_whole_blocks_and_no_namespace() {
        let r = block_range_at(1 << 20, 8192, 512).unwrap();
        assert_eq!((r.slba, r.nlb, r.block_bytes), (2048, 16, 512));
        assert!(block_range_at(100, 512, 512).unwrap_err().contains("offset"));
        assert!(block_range_at(0, 100, 512).unwrap_err().contains("length"));
        assert!(block_range_at(0, 0, 512).is_err());
        assert_eq!(cdb16(&r, Dir::Read).unwrap()[0], SCSIOP_READ16, "the CDB needs no namespace id");
    }

    #[test]
    fn a_passthrough_row_records_the_route_this_os_sends_by() {
        if cfg!(windows) {
            assert_eq!((engine_label(false), engine_label(true)), ("scsi_passthrough", "lookaside+scsi_passthrough"));
        } else {
            assert_eq!((engine_label(false), engine_label(true)), ("io_uring_cmd", "lookaside+io_uring_cmd"));
        }
    }

    #[test]
    fn the_nvme_opcode_comes_from_the_typed_direction_only() {
        assert_eq!(Dir::Read.nvme_opcode(), 0x02, "NVM Read");
        assert_eq!(Dir::Write.nvme_opcode(), 0x01, "NVM Write");
        assert_eq!(Dir::of(true), Dir::Read);
        assert_eq!(Dir::of(false), Dir::Write);
    }

    #[test]
    fn a_byte_request_maps_to_whole_blocks_or_is_refused() {
        let r = request_at(1, 1 << 20, 8192, 4096).unwrap();
        assert_eq!((r.nsid, r.slba, r.nlb, r.block_bytes), (1, 256, 2, 4096), "1 MiB at 4 KiB blocks is LBA 256");
        let r = request_at(2, 1_048_576 + 512, 512, 512).unwrap();
        assert_eq!((r.slba, r.nlb), (2049, 1));
        assert!(request_at(1, 4097, 4096, 4096).unwrap_err().contains("offset"), "a misaligned offset is refused, not truncated");
        assert!(request_at(1, 4096, 4000, 4096).unwrap_err().contains("length"), "a partial block is refused");
        assert!(request_at(1, 0, 0, 4096).is_err(), "an empty request is refused");
        assert!(request_at(0, 0, 4096, 4096).unwrap_err().contains("namespace"), "the read's own validation still runs");
        assert!(request_at(1, 0, 4096, 1000).unwrap_err().contains("power of two"));
    }

    #[test]
    fn a_write_command_differs_from_a_read_only_in_its_opcode() {
        let r = NvmeRead { nsid: 1, slba: 0x1_0000_0010, nlb: 4, block_bytes: 4096 };
        let rd = uring_io_cmd_bytes(&r, Dir::Read, 0xAB00, 30_000).unwrap();
        let wr = uring_io_cmd_bytes(&r, Dir::Write, 0xAB00, 30_000).unwrap();
        assert_eq!(rd[0], 0x02);
        assert_eq!(wr[0], 0x01);
        assert_eq!(rd[1..], wr[1..], "everything after the opcode is the same command");
        assert_eq!(u32::from_le_bytes(wr[44..48].try_into().unwrap()), 1, "cdw11 = slba high");
        assert_eq!(u32::from_le_bytes(wr[36..40].try_into().unwrap()), 16_384, "data_len");
        assert_eq!(wr[1], 0, "flags must be 0: the kernel refuses any other value");
        assert_eq!(uring_io_cmd_bytes(&r, Dir::Read, 0xAB00, 30_000).unwrap(), uring_cmd_bytes(&r, 0xAB00, 30_000).unwrap(), "the read encoder is unchanged");
    }

    #[test]
    fn a_uring_cmd_completion_is_success_errno_or_raw_nvme_status() {
        assert_eq!(uring_cmd_result(0, 4096), CmdResult::Done(4096), "0 means the whole transfer");
        assert_eq!(uring_cmd_result(-5, 4096), CmdResult::Errno(5));
        assert_eq!(uring_cmd_result(-95, 4096), CmdResult::Errno(95), "EOPNOTSUPP (no big SQE/CQE) stays an errno");
        assert_eq!(uring_cmd_result(0x4002, 4096), CmdResult::NvmeStatus(0x4002), "a positive value is the NVMe status, kept raw");
        assert_eq!(uring_cmd_result(i32::MIN, 4096), CmdResult::Errno(1u32 << 31), "no overflow on the most negative value");
    }

    #[test]
    fn the_scsi_opcode_comes_from_the_typed_direction_only() {
        assert_eq!(Dir::Read.scsi_opcode(), 0x88, "READ(16)");
        assert_eq!(Dir::Write.scsi_opcode(), 0x8A, "WRITE(16)");
        // A 100%-read row builds its CDB from Dir::of(true): it can never carry the WRITE(16) opcode.
        let r = NvmeRead { nsid: 1, slba: 7, nlb: 1, block_bytes: 512 };
        assert_eq!(cdb16(&r, Dir::of(true)).unwrap()[0], SCSIOP_READ16);
        assert_ne!(cdb16(&r, Dir::of(true)).unwrap()[0], SCSIOP_WRITE16);
    }

    #[test]
    fn the_pass_through_ioctl_needs_a_read_write_handle() {
        assert_eq!(IOCTL_SCSI_PASS_THROUGH_DIRECT, (4 << 16) | (3 << 14) | (0x405 << 2), "CTL_CODE(4, 0x405, METHOD_BUFFERED, R|W)");
        assert!(ioctl_needs_read_write_handle(IOCTL_SCSI_PASS_THROUGH_DIRECT));
        assert!(!ioctl_needs_read_write_handle(0x002D_1400), "IOCTL_STORAGE_QUERY_PROPERTY is FILE_ANY_ACCESS");
    }

    #[test]
    fn cdb16_carries_the_lba_and_block_count_big_endian() {
        let r = NvmeRead { nsid: 1, slba: 0x0102_0304_0506_0708, nlb: 0x1_0000, block_bytes: 512 };
        let c = cdb16(&r, Dir::Read).unwrap();
        assert_eq!(c[0], 0x88);
        assert_eq!(c[1], 0, "no FUA, no DPO");
        assert_eq!(&c[2..10], &[1, 2, 3, 4, 5, 6, 7, 8], "LBA big endian");
        assert_eq!(&c[10..14], &[0, 1, 0, 0], "65536 blocks big endian (one-based, unlike NVMe NLB)");
        assert_eq!((c[14], c[15]), (0, 0));
        let w = cdb16(&NvmeRead { nsid: 1, slba: 0x10, nlb: 8, block_bytes: 4096 }, Dir::Write).unwrap();
        assert_eq!(w[0], 0x8A);
        assert_eq!(&w[2..14], &[0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0, 0, 8]);
        assert!(cdb16(&NvmeRead { nsid: 1, slba: 0, nlb: 0, block_bytes: 512 }, Dir::Read).is_err(), "zero blocks is refused (READ(16) would move nothing)");
    }

    /// SDK 10.0.26100 `shared/ntddscsi.h` SCSI_PASS_THROUGH_DIRECT, derived by natural alignment.
    #[test]
    fn sptd_layout_matches_ntddscsi_for_this_bitness() {
        use std::mem::{offset_of, size_of};
        assert_eq!(offset_of!(ScsiPassThroughDirect, scsi_status), 2);
        assert_eq!(offset_of!(ScsiPassThroughDirect, cdb_length), 6);
        assert_eq!(offset_of!(ScsiPassThroughDirect, sense_info_length), 7);
        assert_eq!(offset_of!(ScsiPassThroughDirect, data_in), 8);
        assert_eq!(offset_of!(ScsiPassThroughDirect, data_transfer_length), 0x0C);
        assert_eq!(offset_of!(ScsiPassThroughDirect, time_out_value), 0x10);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(offset_of!(ScsiPassThroughDirect, data_buffer), 0x18);
            assert_eq!(offset_of!(ScsiPassThroughDirect, sense_info_offset), 0x20);
            assert_eq!(offset_of!(ScsiPassThroughDirect, cdb), 0x24);
            assert_eq!(size_of::<ScsiPassThroughDirect>(), 0x38);
            assert_eq!(offset_of!(SptdWithSense, sense), 0x38);
            assert_eq!(size_of::<SptdWithSense>(), 0x58);
        }
        #[cfg(target_pointer_width = "32")]
        {
            assert_eq!(offset_of!(ScsiPassThroughDirect, data_buffer), 0x14);
            assert_eq!(offset_of!(ScsiPassThroughDirect, sense_info_offset), 0x18);
            assert_eq!(offset_of!(ScsiPassThroughDirect, cdb), 0x1C);
            assert_eq!(size_of::<ScsiPassThroughDirect>(), 0x2C);
            assert_eq!(offset_of!(SptdWithSense, sense), 0x2C);
            assert_eq!(size_of::<SptdWithSense>(), 0x4C);
        }
    }

    #[cfg(windows)]
    #[test]
    fn sptd_layout_matches_the_windows_crate_struct() {
        use std::mem::{offset_of, size_of};
        use windows::Win32::Storage::IscsiDisc::SCSI_PASS_THROUGH_DIRECT as W;
        assert_eq!(size_of::<ScsiPassThroughDirect>(), size_of::<W>());
        assert_eq!(offset_of!(ScsiPassThroughDirect, data_transfer_length), offset_of!(W, DataTransferLength));
        assert_eq!(offset_of!(ScsiPassThroughDirect, data_buffer), offset_of!(W, DataBuffer));
        assert_eq!(offset_of!(ScsiPassThroughDirect, sense_info_offset), offset_of!(W, SenseInfoOffset));
        assert_eq!(offset_of!(ScsiPassThroughDirect, cdb), offset_of!(W, Cdb));
        assert_eq!(IOCTL_SCSI_PASS_THROUGH_DIRECT, windows::Win32::Storage::IscsiDisc::IOCTL_SCSI_PASS_THROUGH_DIRECT);
    }

    #[test]
    fn a_built_request_points_at_its_own_sense_area_and_buffer() {
        let mut buf = vec![0u8; 8192];
        let r = NvmeRead { nsid: 1, slba: 0x800, nlb: 2, block_bytes: 4096 };
        let p = SptdWithSense::build(&r, Dir::Read, buf.as_mut_ptr(), 30).unwrap();
        assert_eq!(p.sptd.length as usize, std::mem::size_of::<ScsiPassThroughDirect>(), "Length is sizeof(SCSI_PASS_THROUGH_DIRECT)");
        assert_eq!(p.sptd.sense_info_offset as usize, std::mem::offset_of!(SptdWithSense, sense), "sense follows the struct");
        assert_eq!(p.sptd.sense_info_length as usize, SENSE_LEN);
        assert_eq!(p.sptd.cdb_length, 16);
        assert_eq!(p.sptd.data_in, SCSI_IOCTL_DATA_IN);
        assert_eq!(p.sptd.data_transfer_length, 8192);
        assert_eq!(p.sptd.time_out_value, 30);
        assert_eq!(p.sptd.data_buffer as usize, buf.as_mut_ptr() as usize);
        assert_eq!(p.sptd.cdb, cdb16(&r, Dir::Read).unwrap());
        let w = SptdWithSense::build(&r, Dir::Write, buf.as_mut_ptr(), 30).unwrap();
        assert_eq!(w.sptd.data_in, SCSI_IOCTL_DATA_OUT);
        assert_eq!(w.sptd.cdb[0], SCSIOP_WRITE16);
        assert!(SptdWithSense::build(&NvmeRead { nsid: 0, slba: 0, nlb: 0, block_bytes: 512 }, Dir::Read, buf.as_mut_ptr(), 30).is_err(), "block validation runs first");
        assert!(SptdWithSense::build(&NvmeRead { nsid: 0, slba: 0, nlb: 1, block_bytes: 512 }, Dir::Read, buf.as_mut_ptr(), 30).is_ok(), "a SCSI request carries no namespace id, so 0 is fine");
        assert!(SptdWithSense::build(&r, Dir::Read, std::ptr::null_mut(), 30).is_err(), "no buffer is refused");
        assert!(SptdWithSense::build(&r, Dir::Read, buf.as_mut_ptr(), 0).is_err(), "a request needs a timeout");
    }

    #[test]
    fn sense_is_decoded_from_fixed_and_descriptor_formats_and_kept_raw() {
        // Fixed format: 70h, key at byte 2 (low nibble), additional length at 7, ASC 12, ASCQ 13. Medium error 03/11/00.
        let mut f = [0u8; 32];
        f[0] = 0x70;
        f[2] = 0x03;
        f[7] = 10;
        f[12] = 0x11;
        f[13] = 0x00;
        let s = parse_sense(&f, 18);
        assert_eq!((s.response_code, s.key, s.asc, s.ascq), (0x70, Some(0x03), Some(0x11), Some(0x00)));
        assert_eq!(s.raw, f[..18].to_vec(), "raw bytes are kept as returned");
        // Descriptor format: 72h, key at byte 1, ASC 2, ASCQ 3. Illegal request 05/24/00 (invalid field in CDB).
        let d = [0x72u8, 0x05, 0x24, 0x00, 0, 0, 0, 0];
        let s = parse_sense(&d, 8);
        assert_eq!((s.response_code, s.key, s.asc, s.ascq), (0x72, Some(0x05), Some(0x24), Some(0x00)));
        // Hostile input: short, empty, a valid length past the buffer, an unknown format.
        assert_eq!(parse_sense(&f, 3).asc, None, "ASC is not read past the valid bytes");
        assert_eq!(parse_sense(&f, 3).key, Some(0x03));
        assert_eq!(parse_sense(&[], 18), Sense { raw: vec![], response_code: 0, key: None, asc: None, ascq: None });
        assert_eq!(parse_sense(&f[..4], 99).raw.len(), 4, "valid is clamped to the buffer");
        let u = parse_sense(&[0x7F, 1, 2, 3], 4);
        assert_eq!((u.key, u.asc, u.raw.len()), (None, None, 4), "an unknown format keeps only the raw bytes");
    }

    #[test]
    fn a_pass_through_completion_is_judged_on_status_scsi_status_and_bytes_moved() {
        let mut p = SptdWithSense::zeroed();
        p.sptd.data_transfer_length = 4096;
        assert!(sptd_outcome(0, &p, 4096).is_ok());
        let e = sptd_outcome(0xC000_0185, &p, 4096).unwrap_err();
        assert!(e.contains("C0000185"), "the NTSTATUS is kept: {e}");
        p.sptd.data_transfer_length = 512;
        assert!(sptd_outcome(0, &p, 4096).unwrap_err().contains("short"), "a short transfer is an error");
        p.sptd.data_transfer_length = 4096;
        p.sptd.scsi_status = 0x02;
        p.sptd.sense_info_length = 18;
        p.sense[0] = 0x70;
        p.sense[2] = 0x03;
        p.sense[7] = 10;
        p.sense[12] = 0x11;
        let e = sptd_outcome(0, &p, 4096).unwrap_err();
        assert!(e.contains("SCSI status 0x02") && e.contains("key 0x03") && e.contains("ASC 0x11") && e.contains("70"), "status, decoded sense and raw bytes: {e}");
    }

    #[test]
    fn the_adapter_descriptor_gives_transfer_limit_alignment_and_bus() {
        let mut b = vec![0u8; 32];
        b[0..4].copy_from_slice(&1u32.to_le_bytes());
        b[4..8].copy_from_slice(&32u32.to_le_bytes());
        b[8..12].copy_from_slice(&(128u32 * 1024).to_le_bytes());
        b[16..20].copy_from_slice(&3u32.to_le_bytes());
        b[24] = BUS_TYPE_NVME;
        assert_eq!(parse_adapter_descriptor(&b, 32).unwrap(), AdapterFacts { max_transfer: 128 * 1024, alignment_mask: 3, bus_type: 0x11 });
        assert!(parse_adapter_descriptor(&b, 24).is_err(), "BusType at 24 was not returned");
        assert!(parse_adapter_descriptor(&b[..10], 32).is_err(), "got past the buffer is clamped, then too short");
    }

    #[test]
    fn a_buffer_must_meet_the_adapter_alignment_and_transfer_limit() {
        let a = AdapterFacts { max_transfer: 128 * 1024, alignment_mask: 0xFFF, bus_type: BUS_TYPE_NVME };
        assert!(check_adapter_buffer(0x10_0000, 128 * 1024, &a).is_ok());
        assert!(check_adapter_buffer(0x10_0200, 4096, &a).unwrap_err().contains("align"));
        assert!(check_adapter_buffer(0x10_0000, 256 * 1024, &a).unwrap_err().contains("maximum transfer"));
        let unknown = AdapterFacts { max_transfer: 0, ..a };
        assert!(check_adapter_buffer(0x10_0000, 4096, &unknown).is_err(), "an unknown (0) transfer limit is not taken as unlimited");
    }

    /// N submits that all go pending leave N outstanding with no completion consumed: the stats see overlap.
    #[test]
    fn n_pending_issues_are_n_outstanding_before_any_completion() {
        let mut s = IssueStats::default();
        for _ in 0..32 {
            s.note(true, 20_000);
        }
        assert_eq!((s.pending, s.done_in_call, s.calls), (32, 0, 32));
        assert_eq!(s.verdict(32), None, "every call returned pending: the requests overlapped");
    }

    /// The signature measured on an E18 (QD32 = ~1 ms latency at ~30k IOPS): every IOCTL finished inside its own call, so
    /// the driver serialized the thread's requests and the queue depth reached the device was 1.
    #[test]
    fn calls_that_finish_inside_the_call_are_flagged_as_not_overlapping() {
        let mut s = IssueStats::default();
        for _ in 0..200 {
            s.note(false, 30_000);
        }
        let v = s.verdict(32).expect("serialized");
        assert!(v.contains("queue depth was 1") && v.contains("200 of 200"), "{v}");
        assert_eq!(s.verdict(1), None, "at a requested depth of 1 there is nothing to overlap");
        assert_eq!(IssueStats::default().verdict(32), None, "no calls, no verdict");
        let mut mixed = IssueStats::default();
        for i in 0..100 {
            mixed.note(i % 2 == 0, 5_000);
        }
        assert_eq!(mixed.verdict(32), None, "half pending is real overlap");
    }

    #[test]
    fn a_refused_read_never_reaches_the_ring() {
        let bad = NvmeRead { nsid: 0, slba: 0, nlb: 1, block_bytes: 512 };
        assert!(read_dwords(&bad).is_err());
        assert!(windows_protocol_command_bytes(&bad, 512, 1).is_err());
    }
}

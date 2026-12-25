//! Read-back data verification. Pure logic, shared by Windows and Linux: nothing here touches a
//! file or a device. The engine calls `stamp_request` before a write is sent (the header goes in the request's own
//! buffer), `record_write` when the write completes, and `check_read` on the buffer after a read completes, after the
//! latency stamp, so verify CPU time is never inside the measured latency.
//!
//! Header, one per 4 KiB unit, little-endian, at the start of the unit (48 bytes; the payload is bytes 48..4096):
//!   0..4   magic "MAPV"
//!   4..8   worker that wrote the unit (u32; `SETUP_WORKER` for the prepared fill)
//!   8..16  byte offset of the unit on the target
//!   16..24 generation: the worker's write sequence number (0 for the prepared fill)
//!   24..32 run id (the run's seed, fixed for the whole run)
//!   32..36 CRC32C of the payload (bytes 48..4096)
//!   36..40 CRC32C of bytes 0..36 (the header)
//!   40..48 zero
//!
//! That is the CRC32C header (`VerifyAlgo::Crc32c`, the default, fio's `verify=crc32c`). With `xxhash64` or `sha256`
//! (fio's `verify=xxhash` and `verify=sha256`) the unit carries the 80-byte extended header instead (payload 80..4096):
//!   0..4   magic "MAPX"
//!   4..32  worker, offset, generation and run id, as above
//!   32     algorithm id (2 xxhash64, 3 sha256); 33..40 zero
//!   40..72 payload digest (xxhash64: 8 bytes little-endian then 24 zero; sha256: all 32 bytes)
//!   72..76 CRC32C of bytes 0..72 (the header); 76..80 zero
//!
//! The per-block map (`VerifyMap`, one cell per 4 KiB block of the target, shared by the workers of a run) records the
//! (worker, generation) of the last write that completed on each block, so a read that returns an older write is a
//! stale-data fault, not only a corrupt or misplaced one. Without a map (an existing file MapIO did not write in this
//! run) the check is structural: magic, header and payload checksums and the offset.

use memmap2::{MmapMut, MmapOptions};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// Verify unit: one header per 4 KiB, the same unit as the engine's alignment (`ALIGN`).
pub const UNIT: usize = 4096;
/// Bytes of header at the start of each unit.
pub const HEADER_LEN: usize = 48;
const MAGIC: &[u8; 4] = b"MAPV";
/// Worker number written into the prepared fill (before any test wrote the file). The map packs the worker into 24 bits
/// above a 40-bit generation, so worker numbers must stay below this value (a thread count at or above it is refused).
pub const SETUP_WORKER: u32 = (1 << 24) - 1;
const GEN_BITS: u32 = 40;
const GEN_MASK: u64 = (1 << GEN_BITS) - 1;
/// The value a map cell is stored XORed with: `pack(SETUP_WORKER, 0)`, the prepared fill. A zeroed cell (a new allocation or a
/// new file) therefore reads as the prepared fill, so an untouched map costs no writes.
const FILL: u64 = (SETUP_WORKER as u64) << GEN_BITS;
/// Bytes of map per 4 KiB block: one 8-byte cell and one busy byte.
pub const MAP_BYTES_PER_BLOCK: u64 = 9;
/// The map file in a run's own folder (`VerifyMap::file`).
const MAP_FILE: &str = "verify-map.bin";
/// The default share (percent) of the memory available at run start that a verify map may take in RAM. A larger map is a
/// preallocated file under MapIO's data folder.
pub const DEFAULT_VERIFY_RAM_PCT: u32 = 50;

/// How a run verifies its data (`BenchConfig::verify`). Off by default.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VerifyMode {
    #[default]
    Off,
    /// Every write is stamped; every read is checked against the stamp it should carry.
    OnRead,
    /// A write-only row is stamped, then the whole active range is read back and checked once more (a sweep). The
    /// sweep is timed separately and is not part of the row's throughput or latency.
    WriteThenVerify,
}

impl VerifyMode {
    pub fn name(self) -> &'static str {
        match self {
            VerifyMode::Off => "off",
            VerifyMode::OnRead => "on_read",
            VerifyMode::WriteThenVerify => "write_then_verify",
        }
    }
    pub fn is_on(self) -> bool {
        self != VerifyMode::Off
    }
}

/// The payload digest a run stamps (`BenchConfig::verify_algo`). CRC32C by default.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VerifyAlgo {
    #[default]
    Crc32c,
    Xxhash64,
    Sha256,
}

/// Bytes of the extended header (`xxhash64` and `sha256`).
pub const EXT_HEADER_LEN: usize = 80;
const EXT_MAGIC: &[u8; 4] = b"MAPX";

impl VerifyAlgo {
    pub fn name(self) -> &'static str {
        match self {
            VerifyAlgo::Crc32c => "crc32c",
            VerifyAlgo::Xxhash64 => "xxhash64",
            VerifyAlgo::Sha256 => "sha256",
        }
    }
    /// The id byte the extended header carries (CRC32C has its own header and no id byte).
    pub fn id(self) -> u8 {
        match self {
            VerifyAlgo::Crc32c => 1,
            VerifyAlgo::Xxhash64 => 2,
            VerifyAlgo::Sha256 => 3,
        }
    }
    fn from_id(id: u8) -> Option<VerifyAlgo> {
        match id {
            1 => Some(VerifyAlgo::Crc32c),
            2 => Some(VerifyAlgo::Xxhash64),
            3 => Some(VerifyAlgo::Sha256),
            _ => None,
        }
    }
    /// Header bytes at the start of each 4 KiB unit for this algorithm.
    pub fn header_len(self) -> usize {
        if self == VerifyAlgo::Crc32c { HEADER_LEN } else { EXT_HEADER_LEN }
    }
    /// The 32-byte digest field of the extended header for `payload`.
    fn digest(self, payload: &[u8]) -> [u8; 32] {
        let mut d = [0u8; 32];
        match self {
            VerifyAlgo::Crc32c => d[..4].copy_from_slice(&crc32c(payload).to_le_bytes()),
            VerifyAlgo::Xxhash64 => d[..8].copy_from_slice(&xxh64(payload, 0).to_le_bytes()),
            VerifyAlgo::Sha256 => {
                use sha2::{Digest, Sha256};
                d.copy_from_slice(&Sha256::digest(payload));
            }
        }
        d
    }
}

/// The stamp a write carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub worker: u32,
    pub gen: u64,
    pub run_id: u64,
    pub algo: VerifyAlgo,
}

/// Why a unit failed its check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    NotAHeader { found: [u8; 4] },
    HeaderChecksum { expected: u32, found: u32 },
    Misplaced { expected: u64, found: u64 },
    PayloadChecksum { expected: u32, found: u32 },
    Stale { expected: (u32, u64), found: (u32, u64) },
    OtherRun { expected: u64, found: u64 },
    /// The unit carries another algorithm's header than the run stamps.
    OtherAlgo { expected: VerifyAlgo, found: &'static str },
    /// An xxhash64 or sha256 payload digest that does not match (hex of the first 8 bytes of each).
    PayloadDigest { algo: VerifyAlgo, expected: u64, found: u64 },
}

impl Fault {
    pub fn describe(&self) -> String {
        match self {
            Fault::NotAHeader { found } => format!("no verify header (first bytes {:02x}{:02x}{:02x}{:02x})", found[0], found[1], found[2], found[3]),
            Fault::HeaderChecksum { expected, found } => format!("header checksum {found:08x}, expected {expected:08x}"),
            Fault::Misplaced { expected, found } => format!("the header belongs to byte offset {found}, not {expected}"),
            Fault::PayloadChecksum { expected, found } => format!("payload checksum {found:08x}, expected {expected:08x}"),
            Fault::Stale { expected, found } => format!("written by worker {} generation {}, expected worker {} generation {}", found.0, found.1, expected.0, expected.1),
            Fault::OtherRun { expected, found } => format!("written by run {found:016x}, expected run {expected:016x}"),
            Fault::OtherAlgo { expected, found } => format!("stamped with {found}, expected {}", expected.name()),
            Fault::PayloadDigest { algo, expected, found } => format!("payload {} {found:016x}, expected {expected:016x}", algo.name()),
        }
    }
}

/// What a read must match. `expected` is the (worker, generation) the map holds for the block, or None for a
/// structural check; `run_id` is None when the run did not write the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    pub expected: Option<(u32, u64)>,
    pub run_id: Option<u64>,
    /// The algorithm the run stamps; None accepts either header (an existing file this run did not write).
    pub algo: Option<VerifyAlgo>,
}

/// XXH64 (Yann Collet's xxHash, 64-bit), pure. Checked against the reference vectors in the tests.
pub fn xxh64(data: &[u8], seed: u64) -> u64 {
    const P1: u64 = 0x9E37_79B1_85EB_CA87;
    const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
    const P3: u64 = 0x1656_67B1_9E37_79F9;
    const P4: u64 = 0x85EB_CA77_C2B2_AE63;
    const P5: u64 = 0x27D4_EB2F_1656_67C5;
    fn round(acc: u64, input: u64) -> u64 {
        acc.wrapping_add(input.wrapping_mul(P2)).rotate_left(31).wrapping_mul(P1)
    }
    fn merge(acc: u64, val: u64) -> u64 {
        (acc ^ round(0, val)).wrapping_mul(P1).wrapping_add(P4)
    }
    let r64 = |b: &[u8]| u64::from_le_bytes(b[..8].try_into().expect("8 bytes"));
    let len = data.len() as u64;
    let mut rest = data;
    let mut h = if data.len() >= 32 {
        let mut v = [seed.wrapping_add(P1).wrapping_add(P2), seed.wrapping_add(P2), seed, seed.wrapping_sub(P1)];
        let (stripes, tail32) = data.as_chunks::<32>();
        for s in stripes {
            for (i, acc) in v.iter_mut().enumerate() {
                *acc = round(*acc, r64(&s[i * 8..]));
            }
        }
        rest = tail32;
        let mut h = v[0].rotate_left(1).wrapping_add(v[1].rotate_left(7)).wrapping_add(v[2].rotate_left(12)).wrapping_add(v[3].rotate_left(18));
        for acc in v {
            h = merge(h, acc);
        }
        h
    } else {
        seed.wrapping_add(P5)
    };
    h = h.wrapping_add(len);
    while rest.len() >= 8 {
        h = (h ^ round(0, r64(rest))).rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        rest = &rest[8..];
    }
    if rest.len() >= 4 {
        let k = u32::from_le_bytes(rest[..4].try_into().expect("4 bytes")) as u64;
        h = (h ^ k.wrapping_mul(P1)).rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        rest = &rest[4..];
    }
    for &b in rest {
        h = (h ^ (b as u64).wrapping_mul(P5)).rotate_left(11).wrapping_mul(P1);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^= h >> 29;
    h = h.wrapping_mul(P3);
    h ^ (h >> 32)
}

/// CRC32C (Castagnoli, reflected, slicing-by-8). Pure, no table generation at run time.
pub fn crc32c(data: &[u8]) -> u32 {
    let t = &CRC_TABLES;
    let mut crc = !0u32;
    let (chunks, tail8) = data.as_chunks::<8>();
    for c in chunks {
        let lo = crc ^ u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        let hi = u32::from_le_bytes([c[4], c[5], c[6], c[7]]);
        crc = t[7][(lo & 0xFF) as usize]
            ^ t[6][((lo >> 8) & 0xFF) as usize]
            ^ t[5][((lo >> 16) & 0xFF) as usize]
            ^ t[4][(lo >> 24) as usize]
            ^ t[3][(hi & 0xFF) as usize]
            ^ t[2][((hi >> 8) & 0xFF) as usize]
            ^ t[1][((hi >> 16) & 0xFF) as usize]
            ^ t[0][(hi >> 24) as usize];
    }
    for &b in tail8 {
        crc = t[0][((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

const fn build_crc_tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0x82F6_3B78 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut i = 0;
    while i < 256 {
        let mut s = 1;
        while s < 8 {
            let prev = t[s - 1][i];
            t[s][i] = (prev >> 8) ^ t[0][(prev & 0xFF) as usize];
            s += 1;
        }
        i += 1;
    }
    t
}

static CRC_TABLES: [[u32; 256]; 8] = build_crc_tables();

fn pack(worker: u32, gen: u64) -> u64 {
    debug_assert!(worker <= SETUP_WORKER, "worker {worker} does not fit the verify map");
    ((worker as u64) << GEN_BITS) | (gen & GEN_MASK)
}

/// Writes the header into the first `HEADER_LEN` bytes of a 4 KiB `unit` whose byte offset is `off`. The payload checksum is
/// taken over the payload as it is when this runs, so the stamp must be the last write to the unit.
pub fn stamp_unit(unit: &mut [u8], off: u64, st: Stamp) {
    if st.algo != VerifyAlgo::Crc32c {
        let digest = st.algo.digest(&unit[EXT_HEADER_LEN..]);
        unit[0..4].copy_from_slice(EXT_MAGIC);
        unit[4..8].copy_from_slice(&st.worker.to_le_bytes());
        unit[8..16].copy_from_slice(&off.to_le_bytes());
        unit[16..24].copy_from_slice(&st.gen.to_le_bytes());
        unit[24..32].copy_from_slice(&st.run_id.to_le_bytes());
        unit[32..40].fill(0);
        unit[32] = st.algo.id();
        unit[40..72].copy_from_slice(&digest);
        let header_crc = crc32c(&unit[..72]);
        unit[72..76].copy_from_slice(&header_crc.to_le_bytes());
        unit[76..EXT_HEADER_LEN].fill(0);
        return;
    }
    let payload_crc = crc32c(&unit[HEADER_LEN..]);
    unit[0..4].copy_from_slice(MAGIC);
    unit[4..8].copy_from_slice(&st.worker.to_le_bytes());
    unit[8..16].copy_from_slice(&off.to_le_bytes());
    unit[16..24].copy_from_slice(&st.gen.to_le_bytes());
    unit[24..32].copy_from_slice(&st.run_id.to_le_bytes());
    unit[32..36].copy_from_slice(&payload_crc.to_le_bytes());
    let header_crc = crc32c(&unit[..36]);
    unit[36..40].copy_from_slice(&header_crc.to_le_bytes());
    unit[40..HEADER_LEN].fill(0);
}

/// Stamps every unit of a request of `buf.len()` bytes that starts at byte offset `off`.
pub fn stamp_request(buf: &mut [u8], off: u64, st: Stamp) {
    for (i, unit) in buf.as_chunks_mut::<UNIT>().0.iter_mut().enumerate() {
        stamp_unit(unit, off + (i * UNIT) as u64, st);
    }
}

/// Checks one unit read from byte offset `off`.
pub fn check_unit(unit: &[u8], off: u64, want: Want) -> Result<(), Fault> {
    let found_magic = [unit[0], unit[1], unit[2], unit[3]];
    let extended = &found_magic == EXT_MAGIC;
    if &found_magic != MAGIC && !extended {
        return Err(Fault::NotAHeader { found: found_magic });
    }
    let le32 = |at: usize| u32::from_le_bytes([unit[at], unit[at + 1], unit[at + 2], unit[at + 3]]);
    let le64 = |at: usize| u64::from_le_bytes(unit[at..at + 8].try_into().expect("8 bytes"));
    let crc_at = if extended { 72 } else { 36 };
    let header_crc = crc32c(&unit[..crc_at]);
    if header_crc != le32(crc_at) {
        return Err(Fault::HeaderChecksum { expected: header_crc, found: le32(crc_at) });
    }
    // The header checksum passed, so the algorithm byte is the one the writer put there.
    let algo = if extended {
        match VerifyAlgo::from_id(unit[32]) {
            Some(a) if a != VerifyAlgo::Crc32c => a,
            _ => return Err(Fault::NotAHeader { found: found_magic }),
        }
    } else {
        VerifyAlgo::Crc32c
    };
    if let Some(exp) = want.algo {
        if exp != algo {
            return Err(Fault::OtherAlgo { expected: exp, found: algo.name() });
        }
    }
    let stamped_off = le64(8);
    if stamped_off != off {
        return Err(Fault::Misplaced { expected: off, found: stamped_off });
    }
    if extended {
        let digest = algo.digest(&unit[EXT_HEADER_LEN..]);
        if digest[..] != unit[40..72] {
            return Err(Fault::PayloadDigest { algo, expected: le64(40), found: u64::from_le_bytes(digest[..8].try_into().expect("8 bytes")) });
        }
    } else {
        let payload_crc = crc32c(&unit[HEADER_LEN..]);
        if payload_crc != le32(32) {
            return Err(Fault::PayloadChecksum { expected: le32(32), found: payload_crc });
        }
    }
    let found_run = le64(24);
    if let Some(run) = want.run_id {
        if found_run != run {
            return Err(Fault::OtherRun { expected: run, found: found_run });
        }
    }
    if let Some(exp) = want.expected {
        let found = (le32(4), le64(16));
        if found != exp {
            return Err(Fault::Stale { expected: exp, found });
        }
    }
    Ok(())
}

/// The blocks a write of `len` bytes at byte `off` touches: the first block's index and how many blocks, counting a
/// partial block at either end (a 4 KiB write at byte 512 touches two blocks).
fn block_span(off: u64, len: u64) -> (usize, usize) {
    let first = off / UNIT as u64;
    let Some(end) = off.checked_add(len).filter(|_| len != 0) else { return (0, 0) };
    let end = end.div_ceil(UNIT as u64);
    match (usize::try_from(first), usize::try_from(end)) {
        (Ok(first), Ok(end)) => (first, end - first),
        _ => (0, 0),
    }
}

/// Bytes a map of `blocks` 4 KiB blocks takes: one 8-byte cell and one busy byte per block.
pub fn map_bytes(blocks: u64) -> u64 {
    blocks.saturating_mul(MAP_BYTES_PER_BLOCK)
}

/// Where a run's map lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapHome {
    Ram,
    File,
}

/// Chooses RAM for a map of `blocks` blocks when it fits `ram_pct` percent of the memory available now, else a file. Unknown
/// available memory is a file (never a blind allocation), and a 0 percent share keeps every map in a file.
pub fn plan_map(blocks: u64, available_ram: Option<u64>, ram_pct: u32) -> MapHome {
    match available_ram {
        Some(avail) if ram_pct > 0 && (map_bytes(blocks) as u128) * 100 <= (avail as u128) * (ram_pct.min(100) as u128) => MapHome::Ram,
        _ => MapHome::File,
    }
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

/// The refusal for a map file the volume cannot hold, with the size it needs; None when it fits.
pub fn map_space_refusal(blocks: u64, free: Option<u64>) -> Option<String> {
    let need = map_bytes(blocks);
    match free {
        Some(f) if f >= need => None,
        Some(f) => Some(format!(
            "Refused: the verify map for {blocks} blocks needs {} and its volume has {} free. Free {} more, or use a smaller target.",
            gib(need),
            gib(f),
            gib(need - f)
        )),
        None => Some(format!("Refused: could not read the free space for the verify map ({} needed).", gib(need))),
    }
}

/// The per-block map: the (worker, generation) of the last write that completed on each 4 KiB block of a target.
///
/// Two backings give the same answers. `ram` keeps the cells in memory; `file` maps a file in a run's own folder.
/// Storage is reserved before the first mapped write. Cells store their value XORed with `FILL`, so a zeroed cell reads as the
/// prepared fill in both backings.
pub struct VerifyMap {
    generation: AtomicU64,
    store: Store,
    blocks: usize,
}

enum Store {
    Ram { cells: Box<[AtomicU64]>, busy: Box<[AtomicU8]> },
    File {
        /// Owns the mapping that `base` points into. Taken (unmapped) in `drop` before the file is removed.
        map: Option<MmapMut>,
        /// Kept open for the life of the map; taken (closed) in `drop` before the file is removed.
        file: Option<File>,
        /// Start of the mapping: `blocks` cells (8 bytes each), then `blocks` busy bytes.
        base: *mut u8,
        path: PathBuf,
        /// The run folder the file was created in; removed in `drop` when it is empty.
        dir: PathBuf,
    },
}

// SAFETY: the only access to a `File` store's memory is through the atomics that `cells()` and `busy()` return. The mapping
// is owned by this value and unmapped only in `drop`, which takes `&mut self`, so no reader can outlive it. The raw `base`
// pointer is the only reason the auto traits do not hold; the memory it names is accessed atomically only.
unsafe impl Send for VerifyMap {}
// SAFETY: see the `Send` note above; shared access is atomic loads and stores of the same cells.
unsafe impl Sync for VerifyMap {}

impl VerifyMap {
    // The map outlives all workers and passes. No counter reuse within this run.
    pub(super) fn next_generation(&self) -> Option<u64> {
        let mut old = self.generation.load(Ordering::Relaxed);
        while old < GEN_MASK {
            match self.generation.compare_exchange_weak(old, old + 1, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return Some(old + 1),
                Err(current) => old = current,
            }
        }
        None
    }
    /// A RAM map of `blocks` cells, every block holding the prepared fill (`SETUP_WORKER`, generation 0). Infallible; tests and
    /// the file-free paths use it. A run that must not abort on memory pressure uses `ram` or `open_run_map`.
    #[cfg(test)]
    pub fn new(blocks: usize) -> VerifyMap {
        VerifyMap {
            generation: AtomicU64::new(0),
            store: Store::Ram { cells: (0..blocks).map(|_| AtomicU64::new(0)).collect(), busy: (0..blocks).map(|_| AtomicU8::new(0)).collect() },
            blocks,
        }
    }

    /// A RAM map of `blocks` blocks, or the allocation error (the size asked for is in it) when memory cannot hold it.
    pub fn ram(blocks: usize) -> Result<VerifyMap, String> {
        let mut cells: Vec<AtomicU64> = Vec::new();
        let mut busy: Vec<AtomicU8> = Vec::new();
        let err = |e: std::collections::TryReserveError| format!("Could not allocate the verify map in memory ({} needed): {e}", gib(map_bytes(blocks as u64)));
        cells.try_reserve_exact(blocks).map_err(err)?;
        busy.try_reserve_exact(blocks).map_err(|e| format!("Could not allocate the verify map in memory ({} needed): {e}", gib(map_bytes(blocks as u64))))?;
        cells.extend((0..blocks).map(|_| AtomicU64::new(0)));
        busy.extend((0..blocks).map(|_| AtomicU8::new(0)));
        Ok(VerifyMap { generation: AtomicU64::new(0), store: Store::Ram { cells: cells.into_boxed_slice(), busy: busy.into_boxed_slice() }, blocks })
    }

    /// A file-backed map of `blocks` blocks, in a new file `dir/verify-map.bin` (`dir` must exist and be this run's own folder).
    /// Reserve the backing file first. Running out of space on a mapped page fault can terminate the process.
    /// The file and its private folder are removed when the map is dropped.
    pub fn file(dir: &Path, blocks: usize) -> Result<VerifyMap, String> {
        let bytes = map_bytes(blocks as u64);
        if bytes == 0 || bytes > isize::MAX as u64 { return Err("Invalid verification map length".into()); }
        let len = usize::try_from(bytes).map_err(|_| format!("The verify map ({}) is too large for this platform.", gib(bytes)))?;
        let path = dir.join(MAP_FILE);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| format!("Could not create the verify map file {} ({} needed): {e}", path.display(), gib(bytes)))?;
        file.set_len(bytes).map_err(|e| format!("Could not size the verify map file {} to {} bytes: {e}", path.display(), bytes))?;
        super::sys::reserve_map(&file, bytes).map_err(|e| format!("Could not reserve verification map storage: {e}"))?;
        // SAFETY: the file was created just now (create_new) by this process, is exactly `len` bytes long, and is not given to
        // any other process, so no other writer can change the mapped bytes behind the atomics. The mapping is read and written
        // only through `cells()` and `busy()`, inside its own lifetime.
        let mut map = unsafe { MmapOptions::new().len(len).map_mut(&file) }
            .map_err(|e| format!("Could not map the verify map file {} ({} needed): {e}", path.display(), gib(bytes)))?;
        let base = map.as_mut_ptr();
        Ok(VerifyMap { generation: AtomicU64::new(0), store: Store::File { map: Some(map), file: Some(file), base, path, dir: dir.to_path_buf() }, blocks })
    }

    /// The map file's path; None for a RAM map.
    #[cfg(test)]
    pub fn path(&self) -> Option<&Path> {
        match &self.store {
            Store::File { path, .. } => Some(path),
            Store::Ram { .. } => None,
        }
    }

    fn cells(&self) -> &[AtomicU64] {
        match &self.store {
            Store::Ram { cells, .. } => &cells[..],
            // SAFETY: `base` starts a live, page-aligned mapping of `map_bytes(blocks)` bytes (checked when it was made), so its
            // first `blocks * 8` bytes are 8-aligned and hold `blocks` AtomicU64 values; every bit pattern is a valid u64. The
            // mapping lives until `drop`, which needs `&mut self`, so the slice cannot outlive it.
            Store::File { base, .. } => unsafe { std::slice::from_raw_parts(*base as *const AtomicU64, self.blocks) },
        }
    }

    fn busy(&self) -> &[AtomicU8] {
        match &self.store {
            Store::Ram { busy, .. } => &busy[..],
            // SAFETY: the `blocks` busy bytes follow the cells inside the same mapping (`base + blocks * 8` is in bounds), and every
            // byte is a valid AtomicU8. The same lifetime argument as `cells` applies.
            Store::File { base, .. } => unsafe { std::slice::from_raw_parts((*base).add(self.blocks * 8) as *const AtomicU8, self.blocks) },
        }
    }

    /// The (worker, generation) for the block holding byte offset `off`; None past the end of the map.
    pub fn get(&self, off: u64) -> Option<(u32, u64)> {
        let cell = self.cells().get((off / UNIT as u64) as usize)?;
        let v = cell.load(Ordering::Acquire) ^ FILL;
        Some(((v >> GEN_BITS) as u32, v & GEN_MASK))
    }
    pub fn set(&self, off: u64, worker: u32, gen: u64) {
        if let Some(cell) = self.cells().get((off / UNIT as u64) as usize) {
            cell.store(pack(worker, gen) ^ FILL, Ordering::Release);
        }
    }
    /// Takes every block of a write of `len` bytes at `off`. False (and nothing taken) when one of them has a write in flight.
    /// One flag per block: set while a write to the block is in flight. A block takes one write at a time, so the map's last
    /// completed write is the one that landed last (two in-flight writes to one block can complete out of order).
    pub fn claim(&self, off: u64, len: u64) -> bool {
        let busy = self.busy();
        let (first, n) = block_span(off, len);
        if n == 0 || first.checked_add(n).is_none_or(|end| end > busy.len()) { return false; }
        for i in 0..n {
            let Some(flag) = busy.get(first + i) else { continue };
            if flag.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
                // Give back only the blocks taken so far (indices first..first+i), by index.
                for taken in first..first + i {
                    if let Some(f) = busy.get(taken) {
                        f.store(0, Ordering::Release);
                    }
                }
                return false;
            }
        }
        true
    }
    /// Frees the blocks of a write of `len` bytes at `off` (its completion).
    pub fn release(&self, off: u64, len: u64) {
        let busy = self.busy();
        let (first, n) = block_span(off, len);
        for i in 0..n {
            if let Some(flag) = busy.get(first + i) {
                flag.store(0, Ordering::Release);
            }
        }
    }
}

impl Drop for VerifyMap {
    fn drop(&mut self) {
        if let Store::File { map, file, path, dir, .. } = &mut self.store {
            // The mapping and the handle go first: Windows cannot delete a mapped or open file.
            drop(map.take());
            drop(file.take());
            let _ = std::fs::remove_file(&*path);
            let _ = std::fs::remove_dir(&*dir);
        }
    }
}

/// Makes a run's map: RAM when `plan_map` says so and the allocation works, otherwise a file in the new folder `root/unique`.
/// A file is refused before its folder exists when the volume cannot hold it (`map_space_refusal`). Every error carries the
/// real OS error and the size needed.
pub fn open_run_map(blocks: u64, available_ram: Option<u64>, ram_pct: u32, root: &Path, unique: &str) -> Result<VerifyMap, String> {
    let count = usize::try_from(blocks).map_err(|_| "Verification block count exceeds address space")?;
    if plan_map(blocks, available_ram, ram_pct) == MapHome::Ram {
        if let Ok(m) = VerifyMap::ram(count) {
            return Ok(m);
        }
        // A RAM allocation that fails falls through to a file: a map that fits no memory is still possible on disk.
    }
    std::fs::create_dir_all(root).map_err(|e| format!("Could not create the verify map folder {}: {e}", root.display()))?;
    if let Some(refusal) = map_space_refusal(blocks, super::sys::free_bytes_at(root)) {
        return Err(refusal);
    }
    let dir = root.join(unique);
    super::sys::create_private_dir(&dir).map_err(|e| format!("Could not create the verify map folder {}: {e}", dir.display()))?;
    VerifyMap::file(&dir, count).inspect_err(|_| {
        let _ = std::fs::remove_file(dir.join(MAP_FILE));
        let _ = std::fs::remove_dir(&dir);
    })
}

/// The counters and the first fault of one test's verify pass, plus the map and run id it checks against.
pub struct VerifyCtx {
    pub mode: VerifyMode,
    /// The payload digest this run stamps on its writes and expects on its reads.
    pub algo: VerifyAlgo,
    /// The run's id, as the writes of this run stamped it; None for an existing file this run did not write.
    pub run_id: Option<u64>,
    pub map: Option<Arc<VerifyMap>>,
    checked: AtomicU64,
    mismatches: AtomicU64,
    inline: AtomicU64,
    first: Mutex<Option<String>>,
    /// Test only: each read check sleeps this long first, standing in for a slow CRC32C.
    #[cfg(test)]
    pub check_delay: std::time::Duration,
}

/// What a test's verify pass reports (saved in `TestResult::verify`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReport {
    pub mode: String,
    /// The payload digest ("crc32c", "xxhash64" or "sha256"); empty in results saved before the choice existed.
    #[serde(default)]
    pub algo: String,
    pub blocks_checked: u64,
    pub mismatches: u64,
    pub first_mismatch: Option<String>,
    /// Time the write-then-verify sweep took, in milliseconds (0 when the row had no sweep). Kept out of the row's timing.
    #[serde(default)]
    pub sweep_ms: u64,
    /// Reads that were checked on the submitting thread because the checker's queue was full (a checker that falls behind
    /// shows here, rather than as silent latency).
    #[serde(default)]
    pub inline_checks: u64,
}

impl VerifyCtx {
    #[cfg(test)]
    pub fn new(mode: VerifyMode, run_id: Option<u64>, map: Option<Arc<VerifyMap>>) -> VerifyCtx {
        VerifyCtx::with_algo(mode, VerifyAlgo::Crc32c, run_id, map)
    }
    pub fn with_algo(mode: VerifyMode, algo: VerifyAlgo, run_id: Option<u64>, map: Option<Arc<VerifyMap>>) -> VerifyCtx {
        VerifyCtx { mode, algo, run_id, map, checked: AtomicU64::new(0), mismatches: AtomicU64::new(0), inline: AtomicU64::new(0), first: Mutex::new(None), #[cfg(test)] check_delay: std::time::Duration::ZERO }
    }
    /// Checks every 4 KiB unit of a read of `buf` (byte offset `off`). On the first fault the message names the offset.
    pub fn check_read(&self, buf: &[u8], off: u64) -> Result<(), String> {
        self.pause_for_test();
        if buf.is_empty() || !buf.len().is_multiple_of(UNIT) { return Err("incomplete verification unit".into()); }
        for (i, unit) in buf.as_chunks::<UNIT>().0.iter().enumerate() {
            let at = off + (i * UNIT) as u64;
            // An existing file this run did not write (no run id) is checked structurally, under either header.
            let want = Want { expected: self.map.as_ref().and_then(|m| m.get(at)), run_id: self.run_id, algo: self.run_id.map(|_| self.algo) };
            match check_unit(unit, at, want) {
                Ok(()) => {
                    self.checked.fetch_add(1, Ordering::Relaxed);
                }
                Err(f) => {
                    self.mismatches.fetch_add(1, Ordering::Relaxed);
                    let msg = format!("Verify mismatch at byte offset {at}: {}.", f.describe());
                    let mut first = self.first.lock().unwrap_or_else(|e| e.into_inner());
                    if first.is_none() {
                        *first = Some(msg.clone());
                    }
                    return Err(msg);
                }
            }
        }
        Ok(())
    }
    /// Takes the blocks of a write about to be sent (true when there is no map, which is the structural check).
    pub(super) fn next_generation(&self) -> Option<u64> { self.map.as_ref()?.next_generation() }
    pub(super) fn abandon_write(&self, off: u64, len: u64) {
        if let Some(map) = &self.map { map.release(off, len); }
    }
    pub fn claim_write(&self, off: u64, len: u64) -> bool {
        self.map.as_ref().is_none_or(|m| m.claim(off, len))
    }
    /// Records a completed write of `len` bytes at `off` by `worker` with write sequence `gen` on the map, then frees its blocks.
    pub fn record_write(&self, off: u64, len: u64, worker: u32, gen: u64) {
        if let Some(map) = &self.map {
            let (first, n) = block_span(off, len);
            for u in 0..n {
                map.set((first + u) as u64 * UNIT as u64, worker, gen);
            }
            map.release(off, len);
        }
    }
    /// Test only: the time a check or a stamp takes (`check_delay`), standing in for a slow CRC32C. Nothing in a real run.
    #[cfg(test)]
    pub fn pause_for_test(&self) {
        if !self.check_delay.is_zero() {
            std::thread::sleep(self.check_delay);
        }
    }
    #[cfg(not(test))]
    pub fn pause_for_test(&self) {}
    pub fn report(&self) -> VerifyReport {
        VerifyReport {
            mode: self.mode.name().to_string(),
            algo: self.algo.name().to_string(),
            sweep_ms: 0,
            inline_checks: self.inline.load(Ordering::Relaxed),
            blocks_checked: self.checked.load(Ordering::Relaxed),
            mismatches: self.mismatches.load(Ordering::Relaxed),
            first_mismatch: self.first.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }
}

/// Checks reads on a helper thread, so the CRC32C of a completed read never runs on the thread that submits requests and
/// paces them (its time would delay the next submit and show up in intended-start latency). A worker hands each completed
/// read over with `submit` (a copy of the 4 KiB units it landed in), polls `take_fault` at completions, and calls
/// `finish` before it returns, which waits for every queued check. Writes are not checked here: their map record is cheap
/// and stays inline.
pub struct ReadChecker {
    ctx: Arc<VerifyCtx>,
    tx: Option<std::sync::mpsc::SyncSender<CheckJob>>,
    recycled: std::sync::mpsc::Receiver<Vec<u8>>,
    faults: std::sync::mpsc::Receiver<String>,
    handle: Option<std::thread::JoinHandle<()>>,
}

/// Reads queued for the checker at most (4 KiB each). A read that finds the queue full is checked on the submitting thread
/// and counted in `VerifyReport::inline_checks`, so the queue, and the memory it holds, stay bounded.
pub const CHECK_QUEUE_DEPTH: usize = 256;

struct CheckJob {
    data: Vec<u8>,
    off: u64,
}

impl ReadChecker {
    pub fn spawn(ctx: Arc<VerifyCtx>) -> Result<ReadChecker, String> {
        Self::spawn_with(ctx, std::time::Duration::ZERO, CHECK_QUEUE_DEPTH)
    }
    /// A checker whose every check first sleeps `per_check` (tests use it to show that checks run off the submit thread).
    #[cfg(test)]
    pub fn spawn_slow(ctx: Arc<VerifyCtx>, per_check: std::time::Duration) -> Result<ReadChecker, String> {
        Self::spawn_with(ctx, per_check, CHECK_QUEUE_DEPTH)
    }
    #[cfg(test)]
    pub fn spawn_capped(ctx: Arc<VerifyCtx>, per_check: std::time::Duration, depth: usize) -> Result<ReadChecker, String> {
        Self::spawn_with(ctx, per_check, depth)
    }
    fn spawn_with(ctx: Arc<VerifyCtx>, per_check: std::time::Duration, depth: usize) -> Result<ReadChecker, String> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<CheckJob>(depth);
        let thread_ctx = ctx.clone();
        let (recycle_tx, recycled) = std::sync::mpsc::channel::<Vec<u8>>();
        let (fault_tx, faults) = std::sync::mpsc::channel::<String>();
        let handle = std::thread::Builder::new()
            .name("mapio-verify-check".into())
            .spawn(move || {
                for job in rx {
                    if !per_check.is_zero() {
                        std::thread::sleep(per_check);
                    }
                    if let Err(msg) = thread_ctx.check_read(&job.data, job.off) {
                        let _ = fault_tx.send(msg);
                    }
                    let _ = recycle_tx.send(job.data);
                }
            })
            .map_err(|e| format!("Could not start the verify checker thread: {e}"))?;
        Ok(ReadChecker { ctx, tx: Some(tx), recycled, faults, handle: Some(handle) })
    }
    /// Hands a completed read of `data` (at byte offset `off`) to the checker. The copy is the only work on this thread.
    pub fn submit(&mut self, data: &[u8], off: u64) -> Result<(), String> {
        let mut buf = self.recycled.try_recv().unwrap_or_default();
        buf.clear();
        buf.extend_from_slice(data);
        let Some(tx) = &self.tx else {
            return Err("The verify checker was already finished.".to_string());
        };
        match tx.try_send(CheckJob { data: buf, off }) {
            Ok(()) => Ok(()),
            Err(std::sync::mpsc::TrySendError::Full(job)) => {
                self.ctx.inline.fetch_add(1, Ordering::Relaxed);
                self.ctx.check_read(&job.data, job.off)
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                Err("The verify checker thread stopped; reads after this point are not checked.".to_string())
            }
        }
    }
    /// A fault found so far, if any (the checker runs behind the submitting thread).
    pub fn take_fault(&self) -> Option<String> {
        self.faults.try_recv().ok()
    }
    /// Waits for every queued check and returns the faults not yet taken.
    pub fn finish(mut self) -> Vec<String> {
        drop(self.tx.take());
        let mut out = Vec::new();
        if let Some(h) = self.handle.take() {
            if h.join().is_err() {
                out.push("The verify checker thread crashed; reads after its last check were not checked.".to_string());
            }
        }
        out.extend(self.faults.try_iter());
        out
    }
}

/// What the settings of one test look like to the verify rules (`check_settings`).
pub struct VerifyCheck<'a> {
    pub name: &'a str,
    pub read_pct: u32,
    /// Requests the row keeps in flight (queue depth x threads): a write claims its blocks, so the target needs room.
    pub inflight: u64,
    pub bs: u64,
    pub dedupe_pct: u32,
    pub pattern: &'a str,
    pub trim_pct: u32,
    pub existing: bool,
    pub target_bytes: u64,
    /// Threads the row runs: each thread's number is stamped in the 24-bit worker field (`SETUP_WORKER`).
    pub threads: u32,
    /// The run's RAM share for the verify map, a percent (`BenchConfig::verify_ram_pct`).
    pub verify_ram_pct: u32,
}

/// Refuses a verify setting that cannot run, with the reason, before any I/O.
pub fn check_settings(mode: VerifyMode, c: &VerifyCheck) -> Result<(), String> {
    if !mode.is_on() {
        return Ok(());
    }
    let n = c.name;
    if c.bs < UNIT as u64 || !c.bs.is_multiple_of(UNIT as u64) {
        return Err(format!("Refused: {n}: verify needs a block size that is a multiple of 4096 bytes."));
    }
    if c.read_pct > 0 && c.read_pct < 100 {
        return Err(format!("Refused: {n}: verify does not run on a mixed row (reads and writes at once): a read could land on a block being written. Split the row."));
    }
    if mode == VerifyMode::WriteThenVerify && c.read_pct == 100 {
        return Err(format!("Refused: {n}: write-then-verify needs a write row: this row reads only, so nothing written is there to check. Use on_read for a read row."));
    }
    if mode == VerifyMode::WriteThenVerify && c.existing {
        return Err(format!("Refused: {n}: write-then-verify writes the target, and an existing file is read-only here. Use on_read to check it."));
    }
    if c.dedupe_pct > 0 || c.pattern == "cdm_z" {
        return Err(format!("Refused: {n}: verify cannot stamp the shared write source (dedupe or cdm_z), so it would fail its own check. Remove dedupe or cdm_z."));
    }
    if c.trim_pct > 0 {
        return Err(format!("Refused: {n}: trim deallocates blocks that read back as zeros, so verify would report them. Remove the trim share."));
    }
    let blocks = c.target_bytes / UNIT as u64;
    if c.read_pct == 0 && blocks < 2 * c.inflight.max(1) {
        return Err(format!("Refused: {n}: verify needs at least twice as many 4 KiB blocks as requests in flight ({} in flight); this target is too small for the queue depth and threads.", c.inflight));
    }
    // A format limit, not a tuning one: each thread's number must fit the 24-bit worker field of a stamp (SETUP_WORKER is the
    // prepared fill's value, so a thread may not take it).
    if c.threads as u64 >= SETUP_WORKER as u64 {
        return Err(format!("Refused: {n}: verify stamps each thread's number in a 24-bit field, so a row takes fewer than {SETUP_WORKER} threads; this row asks for {}. Use fewer threads.", c.threads));
    }
    if c.verify_ram_pct > 100 {
        return Err(format!("Refused: {n}: the verify map's RAM share is a percent from 0 to 100 (this is {}).", c.verify_ram_pct));
    }
    Ok(())
}

/// Verify on a raw device is allowed: the runner stamps the whole raw range with the prepared-fill header first
/// (`worker::fill_range`, through a serial-checked writable open), and the run counts as a write run, so the typed
/// serial and the raw write gates apply. Kept as a hook so a future target kind that cannot be filled is refused here.
pub fn check_target(_mode: VerifyMode, _physical: bool) -> Result<(), String> {
    Ok(())
}

/// Refuses verify when the step between request offsets is not a multiple of the 4 KiB verify unit. A header, its offset
/// stamp and its claim are all per 4 KiB unit, so an off-grid request would be checked against the wrong place.
pub fn check_grid(mode: VerifyMode, step: u64) -> Result<(), String> {
    if mode.is_on() && !step.is_multiple_of(UNIT as u64) {
        return Err(format!("Refused: verify needs request offsets on a 4096-byte grid, but this test's offset step is {step} bytes. Set the alignment to a multiple of 4096 or turn verify off."));
    }
    Ok(())
}

/// Refuses verify with the sprandom preconditioning pass. That pass rewrites regions of the target with its own unstamped
/// 4 KiB writes, so every region it touched would fail the first read-back; it is not an error in the target.
pub fn check_sprandom(mode: VerifyMode, sprandom: bool) -> Result<(), String> {
    if mode.is_on() && sprandom {
        return Err("Refused: verify cannot run with sprandom preconditioning: the preconditioning writes are not stamped, so every region it rewrote would fail the check. Turn sprandom off or verify off.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_refuses_offsets_off_the_4k_grid() {
        // The step between request offsets is align (or the block size) with a 512-byte floor. A step that is not a
        // multiple of 4096 puts headers and claims off the verify grid, so verify refuses it.
        assert_eq!(check_grid(VerifyMode::Off, 512), Ok(()));
        assert_eq!(check_grid(VerifyMode::OnRead, 4096), Ok(()));
        assert_eq!(check_grid(VerifyMode::OnRead, 8192), Ok(()));
        assert!(check_grid(VerifyMode::OnRead, 512).unwrap_err().contains("4096"));
        assert!(check_grid(VerifyMode::WriteThenVerify, 6144).unwrap_err().contains("4096"));
    }

    #[test]
    fn verify_refuses_the_sprandom_preconditioning_pass() {
        // The preconditioning pass rewrites regions with unstamped writes, so verify with it would fail its own check.
        assert_eq!(check_sprandom(VerifyMode::Off, true), Ok(()));
        assert_eq!(check_sprandom(VerifyMode::OnRead, false), Ok(()));
        assert!(check_sprandom(VerifyMode::OnRead, true).unwrap_err().contains("sprandom"));
        assert!(check_sprandom(VerifyMode::WriteThenVerify, true).unwrap_err().contains("sprandom"));
    }

    fn st(worker: u32, gen: u64) -> Stamp {
        Stamp { worker, gen, run_id: 0xABCD_0001, algo: VerifyAlgo::Crc32c }
    }

    fn unit_at(off: u64, st: Stamp) -> Vec<u8> {
        let mut u: Vec<u8> = (0..UNIT).map(|i| (i as u8).wrapping_mul(31).wrapping_add(7)).collect();
        stamp_unit(&mut u, off, st);
        u
    }

    #[test]
    fn crc32c_matches_the_standard_check_value() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
        assert_eq!(crc32c(b""), 0);
        // Slicing-by-8 and the byte tail agree on an odd length.
        let v: Vec<u8> = (0..1003u32).map(|i| (i * 7) as u8).collect();
        let mut bytewise = !0u32;
        for &b in &v {
            bytewise ^= b as u32;
            for _ in 0..8 {
                bytewise = if bytewise & 1 != 0 { 0x82F6_3B78 ^ (bytewise >> 1) } else { bytewise >> 1 };
            }
        }
        assert_eq!(crc32c(&v), !bytewise);
    }

    #[test]
    fn disable_slat_is_off_by_default_and_round_trips_like_fio() {
        let t: crate::bench::TestSpec = serde_json::from_str(r#"{"name":"r","bs":4096,"qd":1,"threads":1,"seq":false,"read_pct":100}"#).unwrap();
        assert!(!t.disable_slat, "the split is measured unless the row asks");
        assert!(!serde_json::to_string(&t).unwrap().contains("disable_slat"), "off is not written");
        let on: crate::bench::TestSpec = serde_json::from_str(r#"{"name":"r","bs":4096,"qd":1,"threads":1,"seq":false,"read_pct":100,"disable_slat":true}"#).unwrap();
        assert!(on.disable_slat);
    }

    #[test]
    fn xxh64_matches_the_reference_vectors() {
        assert_eq!(xxh64(b"", 0), 0xEF46_DB37_51D8_E999);
        assert_eq!(xxh64(b"abc", 0), 0x44BC_2CF5_AD77_0999);
        assert_eq!(xxh64(b"123456789", 0), 0x8CB8_41DB_40E6_AE83);
        // The payload length of an extended-header unit (4096 - 80), filled i % 251: python xxhash.xxh64 gives this.
        let d: Vec<u8> = (0..4016u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(xxh64(&d, 0), 0x2382_FB9B_0CD6_B7D4);
    }

    #[test]
    fn sha256_digest_matches_the_reference_vector() {
        let d: Vec<u8> = (0..4016u32).map(|i| (i % 251) as u8).collect();
        let want = "aa5577afd580e7bd2e0675c1cdbcb6d79c4e365b01f5c3f7718e2100d58c10c9";
        let got: String = VerifyAlgo::Sha256.digest(&d).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want);
    }

    fn st_algo(algo: VerifyAlgo) -> Stamp {
        Stamp { worker: 3, gen: 9, run_id: 0xABCD_0001, algo }
    }

    #[test]
    fn every_algorithm_stamps_a_unit_that_checks_clean_and_catches_one_flipped_byte() {
        for algo in [VerifyAlgo::Crc32c, VerifyAlgo::Xxhash64, VerifyAlgo::Sha256] {
            let mut u: Vec<u8> = (0..UNIT as u32).map(|i| (i * 7 % 256) as u8).collect();
            stamp_unit(&mut u, 8192, st_algo(algo));
            let magic: &[u8] = if algo == VerifyAlgo::Crc32c { b"MAPV" } else { b"MAPX" };
            assert_eq!(&u[..4], magic, "{algo:?}");
            let want = Want { expected: Some((3, 9)), run_id: Some(0xABCD_0001), algo: Some(algo) };
            assert_eq!(check_unit(&u, 8192, want), Ok(()), "{algo:?}");
            let mut bad = u.clone();
            bad[algo.header_len() + 500] ^= 1;
            let e = check_unit(&bad, 8192, want).unwrap_err();
            assert!(matches!(e, Fault::PayloadChecksum { .. } | Fault::PayloadDigest { .. }), "{algo:?}: {e:?}");
            let mut hdr = u.clone();
            hdr[20] ^= 1; // generation byte, under the header checksum
            assert!(matches!(check_unit(&hdr, 8192, want), Err(Fault::HeaderChecksum { .. })), "{algo:?}");
            assert!(matches!(check_unit(&u, 4096, want), Err(Fault::Misplaced { .. })), "{algo:?}");
        }
    }

    #[test]
    fn a_unit_stamped_with_another_algorithm_is_named_as_such() {
        let mut u = vec![0x5Au8; UNIT];
        stamp_unit(&mut u, 0, st_algo(VerifyAlgo::Xxhash64));
        let want = Want { expected: None, run_id: None, algo: Some(VerifyAlgo::Sha256) };
        let e = check_unit(&u, 0, want).unwrap_err();
        assert_eq!(e, Fault::OtherAlgo { expected: VerifyAlgo::Sha256, found: "xxhash64" });
        assert!(e.describe().contains("stamped with xxhash64, expected sha256"));
        // A structural check (no algorithm expected) accepts the header it finds.
        assert_eq!(check_unit(&u, 0, Want { expected: None, run_id: None, algo: None }), Ok(()));
    }

    #[test]
    fn the_algorithm_round_trips_through_the_config_and_the_report() {
        let a: VerifyAlgo = serde_json::from_str(r#""xxhash64""#).unwrap();
        assert_eq!(a, VerifyAlgo::Xxhash64);
        assert_eq!(serde_json::to_string(&VerifyAlgo::Sha256).unwrap(), r#""sha256""#);
        assert_eq!(VerifyAlgo::default(), VerifyAlgo::Crc32c);
        let ctx = VerifyCtx::with_algo(VerifyMode::OnRead, VerifyAlgo::Sha256, Some(1), None);
        assert_eq!(ctx.report().algo, "sha256");
        let old: VerifyReport = serde_json::from_str(r#"{"mode":"on_read","blocks_checked":1,"mismatches":0,"first_mismatch":null}"#).unwrap();
        assert_eq!(old.algo, "", "a result saved before the choice existed still loads");
    }

    #[test]
    fn a_stamped_unit_checks_clean_with_its_own_expectation() {
        let u = unit_at(8192, st(3, 9));
        assert_eq!(check_unit(&u, 8192, Want { expected: Some((3, 9)), run_id: Some(0xABCD_0001), algo: None }), Ok(()));
        assert_eq!(check_unit(&u, 8192, Want { expected: None, run_id: None, algo: None }), Ok(()));
    }

    #[test]
    fn one_flipped_payload_byte_fails_the_payload_checksum() {
        let mut u = unit_at(4096, st(1, 1));
        u[2000] ^= 0x01;
        assert!(matches!(check_unit(&u, 4096, Want { expected: None, run_id: None, algo: None }), Err(Fault::PayloadChecksum { .. })));
    }

    #[test]
    fn a_flipped_header_byte_fails_the_header_checksum() {
        let mut u = unit_at(4096, st(1, 1));
        u[17] ^= 0x10;
        assert!(matches!(check_unit(&u, 4096, Want { expected: None, run_id: None, algo: None }), Err(Fault::HeaderChecksum { .. })));
    }

    #[test]
    fn two_swapped_blocks_fail_on_the_offset_they_carry() {
        let a = unit_at(4096, st(2, 5));
        // The unit that sits at 8192 is the one stamped for 4096: a misplaced block.
        assert_eq!(check_unit(&a, 8192, Want { expected: None, run_id: None, algo: None }), Err(Fault::Misplaced { expected: 8192, found: 4096 }));
    }

    #[test]
    fn an_older_generation_is_a_stale_fault() {
        let older = unit_at(4096, st(2, 4));
        let want = Want { expected: Some((2, 5)), run_id: None, algo: None };
        assert_eq!(check_unit(&older, 4096, want), Err(Fault::Stale { expected: (2, 5), found: (2, 4) }));
    }

    #[test]
    fn a_unit_from_another_run_is_refused_when_the_run_is_known() {
        let u = unit_at(4096, st(2, 5));
        assert_eq!(check_unit(&u, 4096, Want { expected: None, run_id: Some(7), algo: None }), Err(Fault::OtherRun { expected: 7, found: 0xABCD_0001 }));
    }

    #[test]
    fn a_unit_without_a_header_is_not_a_header() {
        let u = vec![0x55u8; UNIT];
        assert!(matches!(check_unit(&u, 0, Want { expected: None, run_id: None, algo: None }), Err(Fault::NotAHeader { .. })));
    }

    #[test]
    fn the_map_starts_at_the_fill_and_keeps_the_last_completed_write() {
        let m = VerifyMap::new(4);
        assert_eq!(m.get(0), Some((SETUP_WORKER, 0)));
        m.set(8192, 5, 17);
        assert_eq!(m.get(8192 + 100), Some((5, 17)));
        assert_eq!(m.get(4 * UNIT as u64), None);
    }

    #[test]
    fn a_write_takes_its_blocks_and_a_second_write_to_them_waits_for_the_first() {
        let m = VerifyMap::new(8);
        assert!(m.claim(0, 8192));
        assert!(!m.claim(4096, 4096), "block 1 has a write in flight");
        assert!(m.claim(8192, 4096), "a refused claim takes nothing: block 2 is free");
        m.release(0, 8192);
        assert!(m.claim(4096, 4096), "released blocks can be taken again");
        // record_write sets the generation and frees the blocks (the completion order the map relies on).
        let ctx = VerifyCtx::new(VerifyMode::OnRead, Some(1), Some(std::sync::Arc::new(VerifyMap::new(8))));
        assert!(ctx.claim_write(0, 4096));
        ctx.record_write(0, 4096, 2, 7);
        assert!(ctx.claim_write(0, 4096), "the completion freed the block");
    }

    #[test]
    fn a_refused_claim_frees_only_the_blocks_it_took() {
        // Block 1 is held by another write. A write over blocks 0 and 1 (from byte 512) takes block 0, finds block 1 busy and
        // must give back block 0 only: the held block stays held, and nothing it never took is freed.
        let m = VerifyMap::new(8);
        assert!(m.claim(4096, 4096));
        assert!(!m.claim(512, 4096));
        assert!(!m.claim(4096, 4096), "the other write's block was freed by the refused claim");
        assert!(m.claim(0, 4096), "the block the refused claim took is free again");
    }

    #[test]
    fn a_write_off_the_4k_grid_takes_and_records_every_block_it_touches() {
        // A 4 KiB write at byte 512 touches blocks 0 and 1: both are claimed, both get its generation.
        let m = VerifyMap::new(8);
        assert!(m.claim(512, 4096));
        assert!(!m.claim(4096, 4096), "block 1 is in flight under the unaligned write");
        let ctx = VerifyCtx::new(VerifyMode::OnRead, Some(1), Some(Arc::new(VerifyMap::new(8))));
        assert!(ctx.claim_write(512, 4096));
        ctx.record_write(512, 4096, 3, 11);
        assert_eq!(ctx.map.as_ref().unwrap().get(0), Some((3, 11)));
        assert_eq!(ctx.map.as_ref().unwrap().get(4096), Some((3, 11)));
        assert_eq!(ctx.map.as_ref().unwrap().get(8192), Some((SETUP_WORKER, 0)));
        assert!(ctx.claim_write(4096, 4096), "the completion freed both blocks");
    }

    #[test]
    fn read_checks_run_off_the_submit_thread() {
        // Each check is slowed to 20 ms on the checker thread. Forty reads handed over must return long before the 800 ms
        // the checks would take if they ran on the submitting thread (the latency-clock thread).
        let ctx = Arc::new(VerifyCtx::new(VerifyMode::OnRead, Some(0xABCD_0001), None));
        let mut ck = ReadChecker::spawn_slow(ctx.clone(), std::time::Duration::from_millis(20)).unwrap();
        let good = unit_at(0, st(1, 1));
        let t0 = std::time::Instant::now();
        for _ in 0..40 {
            ck.submit(&good, 0).unwrap();
        }
        assert!(t0.elapsed() < std::time::Duration::from_millis(400), "submitting took {:?}", t0.elapsed());
        assert!(ck.finish().is_empty());
        assert_eq!(ctx.report().blocks_checked, 40, "every read was checked before finish returned");
    }

    #[test]
    fn a_full_check_queue_checks_inline_and_says_so() {
        // The queue holds 4 reads here. Forty reads against 20 ms checks fill it, so some are checked on the submitting thread:
        // every read is still checked, and the report counts the inline ones.
        let ctx = Arc::new(VerifyCtx::new(VerifyMode::OnRead, Some(0xABCD_0001), None));
        let mut ck = ReadChecker::spawn_capped(ctx.clone(), std::time::Duration::from_millis(20), 4).unwrap();
        let good = unit_at(0, st(1, 1));
        for _ in 0..40 {
            ck.submit(&good, 0).unwrap();
        }
        assert!(ck.finish().is_empty());
        let r = ctx.report();
        assert_eq!(r.blocks_checked, 40, "every read was checked");
        assert!(r.inline_checks > 0, "a full queue is checked inline and counted");
    }

    #[test]
    fn a_read_checker_reports_a_fault_when_it_finishes() {
        let ctx = Arc::new(VerifyCtx::new(VerifyMode::OnRead, Some(0xABCD_0001), None));
        let mut ck = ReadChecker::spawn(ctx.clone()).unwrap();
        let mut bad = unit_at(4096, st(1, 1));
        bad[3000] ^= 1;
        ck.submit(&bad, 4096).unwrap();
        let faults = ck.finish();
        assert_eq!(faults.len(), 1);
        assert!(faults[0].contains("offset 4096"), "{faults:?}");
        assert_eq!(ctx.report().mismatches, 1);
    }

    #[test]
    fn a_read_checks_every_unit_and_counts_them() {
        let ctx = VerifyCtx::new(VerifyMode::OnRead, Some(0xABCD_0001), None);
        let mut buf = Vec::new();
        buf.extend(unit_at(0, st(1, 1)));
        buf.extend(unit_at(4096, st(1, 1)));
        assert_eq!(ctx.check_read(&buf, 0), Ok(()));
        assert_eq!(ctx.report().blocks_checked, 2);
        assert_eq!(ctx.report().mismatches, 0);
    }

    #[test]
    fn the_first_fault_names_its_offset_and_is_reported() {
        let ctx = VerifyCtx::new(VerifyMode::OnRead, Some(0xABCD_0001), None);
        let mut buf = Vec::new();
        buf.extend(unit_at(0, st(1, 1)));
        let mut bad = unit_at(4096, st(1, 1));
        bad[3000] ^= 1;
        buf.extend(bad);
        let err = ctx.check_read(&buf, 0).unwrap_err();
        assert!(err.contains("offset 4096"), "{err}");
        let r = ctx.report();
        assert_eq!(r.mismatches, 1);
        assert!(r.first_mismatch.as_deref().unwrap().contains("offset 4096"));
    }

    #[test]
    fn a_write_then_read_with_the_map_expects_the_last_completed_generation() {
        let map = Arc::new(VerifyMap::new(8));
        let ctx = VerifyCtx::new(VerifyMode::OnRead, Some(0xABCD_0001), Some(map.clone()));
        ctx.record_write(0, 4096, 4, 9);
        let mut good = unit_at(0, st(4, 9));
        assert_eq!(ctx.check_read(&good, 0), Ok(()));
        // An older write replayed after the newer one completed is a stale fault.
        good = unit_at(0, st(4, 8));
        assert!(ctx.check_read(&good, 0).unwrap_err().contains("expected worker 4 generation 9"));
    }

    #[test]
    fn a_sweep_refuses_a_mixed_row_and_a_sweep_without_writes() {
        let base = VerifyCheck { name: "r", read_pct: 50, bs: 4096, dedupe_pct: 0, pattern: "random", trim_pct: 0, existing: false, target_bytes: 1 << 30, inflight: 4, threads: 1, verify_ram_pct: DEFAULT_VERIFY_RAM_PCT };
        assert!(check_settings(VerifyMode::OnRead, &base).unwrap_err().contains("mixed"));
        let reads = VerifyCheck { read_pct: 100, ..base };
        assert!(check_settings(VerifyMode::WriteThenVerify, &reads).unwrap_err().contains("nothing written"));
        assert_eq!(check_settings(VerifyMode::Off, &base), Ok(()));
    }

    #[test]
    fn verify_is_allowed_on_a_raw_target_because_the_runner_fills_it() {
        // The runner stamps the whole raw range before the rows (worker::fill_range), so every mode is allowed on raw.
        for m in [VerifyMode::Off, VerifyMode::OnRead, VerifyMode::WriteThenVerify] {
            assert_eq!(check_target(m, true), Ok(()));
            assert_eq!(check_target(m, false), Ok(()));
        }
    }

    #[test]
    fn verify_refuses_block_sizes_dedupe_cdm_trim_existing_and_oversized_maps() {
        let ok = VerifyCheck { name: "w", read_pct: 0, bs: 65536, dedupe_pct: 0, pattern: "random", trim_pct: 0, existing: false, target_bytes: 1 << 30, inflight: 4, threads: 1, verify_ram_pct: DEFAULT_VERIFY_RAM_PCT };
        assert_eq!(check_settings(VerifyMode::OnRead, &ok), Ok(()));
        assert!(check_settings(VerifyMode::OnRead, &VerifyCheck { bs: 2000, ..ok }).is_err());
        assert!(check_settings(VerifyMode::OnRead, &VerifyCheck { dedupe_pct: 10, ..ok }).unwrap_err().contains("dedupe"));
        assert!(check_settings(VerifyMode::OnRead, &VerifyCheck { pattern: "cdm_z", ..ok }).unwrap_err().contains("cdm_z"));
        assert!(check_settings(VerifyMode::OnRead, &VerifyCheck { trim_pct: 5, ..ok }).unwrap_err().contains("trim"));
        assert!(check_settings(VerifyMode::WriteThenVerify, &VerifyCheck { existing: true, ..ok }).unwrap_err().contains("read-only"));
        // No size ceiling: a target past 128 GiB is planned (RAM or a file), never refused for its size.
        assert_eq!(check_settings(VerifyMode::OnRead, &VerifyCheck { target_bytes: 8 << 40, ..ok }), Ok(()));
        // A write needs two free blocks per request in flight, so the claim always finds one.
        assert!(check_settings(VerifyMode::OnRead, &VerifyCheck { target_bytes: 4 * UNIT as u64, inflight: 4, ..ok }).unwrap_err().contains("twice as many"));
    }

    #[test]
    fn verify_refuses_a_thread_count_that_overflows_the_worker_field_and_a_ram_share_over_100() {
        let ok = VerifyCheck { name: "w", read_pct: 0, bs: 4096, dedupe_pct: 0, pattern: "random", trim_pct: 0, existing: false, target_bytes: 1 << 30, inflight: 4, threads: 1, verify_ram_pct: DEFAULT_VERIFY_RAM_PCT };
        assert_eq!(check_settings(VerifyMode::OnRead, &VerifyCheck { threads: SETUP_WORKER - 1, ..ok }), Ok(()));
        let refused = check_settings(VerifyMode::OnRead, &VerifyCheck { threads: SETUP_WORKER, ..ok }).unwrap_err();
        assert!(refused.contains("24-bit") && refused.contains(&SETUP_WORKER.to_string()), "{refused}");
        assert!(check_settings(VerifyMode::OnRead, &VerifyCheck { verify_ram_pct: 101, ..ok }).unwrap_err().contains("percent"));
    }

    #[test]
    fn a_map_is_planned_in_ram_when_it_fits_the_share_of_available_memory_and_in_a_file_otherwise() {
        const GIB: u64 = 1 << 30;
        let two_tb = (2u64 << 40) / UNIT as u64;
        let eight_tb = (8u64 << 40) / UNIT as u64;
        assert_eq!(map_bytes(two_tb), 4 * GIB + 512 * (1 << 20), "8 bytes per cell plus one busy byte per block");
        assert_eq!(map_bytes(eight_tb), 18 * GIB);
        assert_eq!(plan_map(two_tb, Some(64 * GIB), 50), MapHome::Ram);
        assert_eq!(plan_map(two_tb, Some(4 * GIB), 50), MapHome::File, "4.5 GiB does not fit half of 4 GiB");
        assert_eq!(plan_map(eight_tb, Some(16 * GIB), 50), MapHome::File, "18 GiB does not fit half of 16 GiB");
        assert_eq!(plan_map(eight_tb, Some(64 * GIB), 50), MapHome::Ram);
        assert_eq!(plan_map(two_tb, None, 50), MapHome::File, "unknown memory is never a blind allocation");
        assert_eq!(plan_map(two_tb, Some(64 * GIB), 0), MapHome::File, "a 0 percent share keeps every map in a file");
    }

    #[test]
    fn a_map_that_fits_neither_memory_nor_the_disk_is_refused_with_the_size_it_needs() {
        let blocks = (2u64 << 40) / UNIT as u64;
        assert_eq!(map_space_refusal(blocks, Some(map_bytes(blocks))), None, "a volume with exactly the map's bytes free is enough");
        let msg = map_space_refusal(blocks, Some(1 << 30)).expect("too little free space is refused");
        assert!(msg.contains("4.5 GiB") && msg.contains("1.0 GiB"), "{msg}");
        assert!(map_space_refusal(blocks, None).expect("unknown free space is refused").contains("free space"));
    }

    #[test]
    fn a_file_backed_map_gives_the_same_answers_as_the_ram_map_and_removes_its_file() {
        let Some(root) = crate::bench::scratch_dir("verify-map-file") else { return };
        let dir = root.join("run");
        std::fs::create_dir_all(&dir).unwrap();
        let ram = VerifyMap::new(8);
        let file = VerifyMap::file(&dir, 8).expect("a small file map is created");
        // A fresh map of either kind reads as the prepared fill; past its last block it has no answer.
        for m in [&ram, &file] {
            assert_eq!(m.get(0), Some((SETUP_WORKER, 0)));
            assert_eq!(m.get(7 * UNIT as u64), Some((SETUP_WORKER, 0)));
            assert_eq!(m.get(8 * UNIT as u64), None);
        }
        // The same claims, refused claim, completions and releases on both kinds.
        for m in [&ram, &file] {
            assert!(m.claim(512, 4096), "blocks 0 and 1");
            assert!(!m.claim(4096, 4096), "block 1 is in flight");
            m.set(512, 3, 11);
            m.release(512, 4096);
            assert!(m.claim(4096, 4096));
            m.set(8192, 5, 17);
            m.release(4096, 4096);
        }
        for block in 0..8u64 {
            assert_eq!(ram.get(block * UNIT as u64), file.get(block * UNIT as u64), "block {block}");
        }
        assert_eq!(file.get(0), Some((3, 11)));
        assert_eq!(file.get(8192), Some((5, 17)));
        let path = file.path().expect("a file map names its file").to_path_buf();
        assert!(path.exists());
        drop(file);
        assert!(!path.exists(), "the map file is removed when the map is dropped");
        assert!(!dir.exists(), "its run folder is removed with it");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A real file under the test folder: the prepared fill is stamped, a write row stamps and records its writes, a read
    /// row checks every block back clean, and one byte flipped on disk fails the next read with its offset named.
    #[test]
    fn a_verified_file_reads_back_clean_and_a_flipped_byte_is_named_by_offset() {
        verified_round_trip(false);
    }

    #[test]
    fn a_file_backed_map_verifies_a_file_the_same_way_as_the_ram_map() {
        verified_round_trip(true);
    }

    /// The round trip behind both tests above: the run's map is a RAM map, or a file-backed map in the test folder.
    fn verified_round_trip(file_backed: bool) {
        use crate::bench::*;
        let Some(dir) = crate::bench::scratch_dir(if file_backed { "verify-e2e-file" } else { "verify-e2e" }) else { return };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mapio-bench-verify.tmp");
        let seed = 0x5EED_0001u64;
        let size: u64 = 8 << 20;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let traffic_total = std::sync::Arc::new(std::sync::Mutex::new(Traffic::default()));
        let mut o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: crate::bench::buffers::BufPlan::default() };
        let blocks = (size / UNIT as u64 + 1) as usize;
        let map = std::sync::Arc::new(if file_backed {
            let map_dir = dir.join("map");
            std::fs::create_dir_all(&map_dir).unwrap();
            VerifyMap::file(&map_dir, blocks).expect("a file-backed map in the test folder")
        } else {
            VerifyMap::new(blocks)
        });
        let id = worker::prepare_verified(&file, size, &o, seed, &stop, &traffic_total, &|_| {}, Some((seed, VerifyAlgo::Crc32c))).unwrap();
        o.ident = Some(id);
        let write_row = TestSpec { name: "verify write".into(), bs: 4096, qd: 4, threads: 1, seq: false, read_pct: 0, secs: Some(1), ..Default::default() };
        let wctx = std::sync::Arc::new(VerifyCtx::new(VerifyMode::OnRead, Some(seed), Some(map.clone())));
        let w = runner::run_test(&file, size, 1, &write_row, &o, seed, &stop, &traffic_total, Some(wctx), |_, _, _| {}).unwrap();
        let wv = w.verify.expect("a verified row reports its verify pass");
        assert_eq!((wv.mismatches, wv.blocks_checked), (0, 0), "a write-only row checks nothing");
        let read_row = TestSpec { name: "verify read".into(), bs: 4096, qd: 4, threads: 1, seq: true, read_pct: 100, secs: Some(1), ..Default::default() };
        let rctx = std::sync::Arc::new(VerifyCtx::new(VerifyMode::OnRead, Some(seed), Some(map.clone())));
        let r = runner::run_test(&file, size, 1, &read_row, &o, seed, &stop, &traffic_total, Some(rctx), |_, _, _| {}).unwrap();
        let rv = r.verify.expect("the read row reports its verify pass");
        assert!(rv.blocks_checked > 0 && rv.mismatches == 0, "{rv:?}");
        // One byte flipped in block 5 (byte offset 20480) on disk.
        {
            use std::io::{Read, Seek, SeekFrom, Write};
            let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&file).unwrap();
            f.seek(SeekFrom::Start(5 * 4096 + 100)).unwrap();
            let mut b = [0u8; 1];
            f.read_exact(&mut b).unwrap();
            f.seek(SeekFrom::Start(5 * 4096 + 100)).unwrap();
            f.write_all(&[b[0] ^ 0x40]).unwrap();
            f.sync_all().unwrap();
        }
        let bctx = std::sync::Arc::new(VerifyCtx::new(VerifyMode::OnRead, Some(seed), Some(map.clone())));
        let e = runner::run_test(&file, size, 1, &read_row, &o, seed, &stop, &traffic_total, Some(bctx.clone()), |_, _, _| {}).unwrap_err();
        assert!(e.contains("Verify mismatch at byte offset 20480"), "{e}");
        // The row reads the file round and round, and the checks run behind it: the same block can be read again before the stop.
        assert!(bctx.report().mismatches >= 1);
        // The map's own file and folder go before the test folder (Windows keeps a mapped file from being deleted).
        drop(bctx);
        drop(map);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole path for every digest: the prepared fill and the worker's writes stamp with the run's algorithm, a
    /// read row checks clean, and one byte flipped on disk is named by offset. A mismatch between the fill's and the
    /// context's algorithm would fail every untouched block here.
    #[test]
    fn every_digest_reads_back_clean_end_to_end_and_names_a_flipped_byte() {
        use crate::bench::*;
        for (n, algo) in [VerifyAlgo::Crc32c, VerifyAlgo::Xxhash64, VerifyAlgo::Sha256].into_iter().enumerate() {
            let Some(dir) = crate::bench::scratch_dir(&format!("verify-algo-{}", algo.name())) else { return };
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("mapio-bench-verify-algo.tmp");
            let seed = 0x5EED_0100u64 + n as u64;
            let size: u64 = 8 << 20;
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let traffic_total = std::sync::Arc::new(std::sync::Mutex::new(Traffic::default()));
            let mut o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: crate::bench::buffers::BufPlan::default() };
            let map = std::sync::Arc::new(VerifyMap::new((size / UNIT as u64 + 1) as usize));
            let id = worker::prepare_verified(&file, size, &o, seed, &stop, &traffic_total, &|_| {}, Some((seed, algo))).unwrap();
            o.ident = Some(id);
            let head = std::fs::read(&file).unwrap();
            let magic: &[u8] = if algo == VerifyAlgo::Crc32c { b"MAPV" } else { b"MAPX" };
            assert_eq!(&head[..4], magic, "{algo:?}: the fill carries the run's header");
            let ctx = || std::sync::Arc::new(VerifyCtx::with_algo(VerifyMode::OnRead, algo, Some(seed), Some(map.clone())));
            let write_row = TestSpec { name: "verify write".into(), bs: 4096, qd: 4, threads: 1, seq: false, read_pct: 0, secs: Some(1), ..Default::default() };
            runner::run_test(&file, size, 1, &write_row, &o, seed, &stop, &traffic_total, Some(ctx()), |_, _, _| {}).unwrap();
            let read_row = TestSpec { name: "verify read".into(), bs: 4096, qd: 4, threads: 1, seq: true, read_pct: 100, secs: Some(1), ..Default::default() };
            let r = runner::run_test(&file, size, 1, &read_row, &o, seed, &stop, &traffic_total, Some(ctx()), |_, _, _| {}).unwrap();
            let rv = r.verify.expect("the read row reports its verify pass");
            assert!(rv.blocks_checked > 0 && rv.mismatches == 0, "{algo:?}: {rv:?}");
            assert_eq!(rv.algo, algo.name());
            {
                use std::io::{Read, Seek, SeekFrom, Write};
                let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&file).unwrap();
                f.seek(SeekFrom::Start(7 * 4096 + 200)).unwrap();
                let mut b = [0u8; 1];
                f.read_exact(&mut b).unwrap();
                f.seek(SeekFrom::Start(7 * 4096 + 200)).unwrap();
                f.write_all(&[b[0] ^ 0x10]).unwrap();
                f.sync_all().unwrap();
            }
            let bad = ctx();
            let e = runner::run_test(&file, size, 1, &read_row, &o, seed, &stop, &traffic_total, Some(bad.clone()), |_, _, _| {}).unwrap_err();
            assert!(e.contains("Verify mismatch at byte offset 28672"), "{algo:?}: {e}");
            assert!(e.contains(if algo == VerifyAlgo::Crc32c { "payload checksum" } else { algo.name() }), "{algo:?}: {e}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A paced write row (100 IOPS, a 2 ms stamp on every write) keeps its intended-start latency: the stamp is computed
    /// while the request is held for its due time, so it does not delay the submit.
    #[test]
    fn a_paced_write_row_with_slow_stamps_keeps_its_latency() {
        use crate::bench::*;
        let Some(dir) = crate::bench::scratch_dir("verify-paced-w") else { return };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mapio-bench-verify-paced-w.tmp");
        let seed = 0x5EED_0003u64;
        let size: u64 = 8 << 20;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let traffic_total = std::sync::Arc::new(std::sync::Mutex::new(Traffic::default()));
        let mut o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: crate::bench::buffers::BufPlan::default() };
        let map = std::sync::Arc::new(VerifyMap::new((size / UNIT as u64 + 1) as usize));
        let id = worker::prepare_verified(&file, size, &o, seed, &stop, &traffic_total, &|_| {}, Some((seed, VerifyAlgo::Crc32c))).unwrap();
        o.ident = Some(id);
        let mut ctx = VerifyCtx::new(VerifyMode::OnRead, Some(seed), Some(map.clone()));
        ctx.check_delay = std::time::Duration::from_millis(2);
        let write_row = TestSpec { name: "verify paced write".into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 0, secs: Some(1), rate_iops: Some(100), ..Default::default() };
        let r = runner::run_test(&file, size, 1, &write_row, &o, seed, &stop, &traffic_total, Some(Arc::new(ctx)), |_, _, _| {}).unwrap();
        assert!(r.p50_us < 1000.0, "paced write p50 is {} us: a 2 ms stamp held the submit thread", r.p50_us);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A paced read row (200 IOPS, a 5 ms check on every read) keeps its intended-start latency: the checks run on the
    /// checker thread, so no request waits behind one. Checking inline would hold each submit for the 5 ms and the
    /// latency would climb with each request.
    #[test]
    fn a_paced_read_row_with_slow_checks_keeps_its_latency() {
        use crate::bench::*;
        let Some(dir) = crate::bench::scratch_dir("verify-paced") else { return };
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mapio-bench-verify-paced.tmp");
        let seed = 0x5EED_0002u64;
        let size: u64 = 8 << 20;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let traffic_total = std::sync::Arc::new(std::sync::Mutex::new(Traffic::default()));
        let mut o = Opts { flush_timeout_s: None, series_dir: Err(String::new()), trace_dir: None, unbuffered: true, write_through: false, pattern: "random".into(), ident: None, physical: None, raw_edge: 0, volumes_checked: false, error_log: None, existing: false, affinity: Affinity::None, affinity_start: 0, affinity_list: Vec::new(), topology: None, per_entry_stamp: false, sync_q1: false, tuning: Tuning::default(), buffers: crate::bench::buffers::BufPlan::default() };
        let map = std::sync::Arc::new(VerifyMap::new((size / UNIT as u64 + 1) as usize));
        let id = worker::prepare_verified(&file, size, &o, seed, &stop, &traffic_total, &|_| {}, Some((seed, VerifyAlgo::Crc32c))).unwrap();
        o.ident = Some(id);
        let mut ctx = VerifyCtx::new(VerifyMode::OnRead, Some(seed), Some(map.clone()));
        ctx.check_delay = std::time::Duration::from_millis(5);
        let read_row = TestSpec { name: "verify paced read".into(), bs: 4096, qd: 1, threads: 1, seq: false, read_pct: 100, secs: Some(1), rate_iops: Some(200), ..Default::default() };
        let r = runner::run_test(&file, size, 1, &read_row, &o, seed, &stop, &traffic_total, Some(Arc::new(ctx)), |_, _, _| {}).unwrap();
        let rv = r.verify.clone().expect("the verified row reports its verify pass");
        assert!(rv.blocks_checked > 0 && rv.mismatches == 0, "{rv:?}");
        assert_eq!(rv.inline_checks, 0, "the checker kept up at 200 IOPS, so no read was checked on the submit thread");
        assert!(r.p50_us < 2000.0, "paced read p50 is {} us: a 5 ms check held the submit thread", r.p50_us);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
#[test]
fn replay_of_the_same_worker_and_offset_from_a_previous_pass_is_stale() {
    let m = Arc::new(VerifyMap::new(1));
    let ctx = VerifyCtx::new(VerifyMode::OnRead, Some(77), Some(m.clone()));
    let mut buf = [0u8; UNIT];
    let first = m.next_generation().unwrap();
    stamp_request(&mut buf, 0, Stamp { worker: 0, gen: first, run_id: 77, algo: VerifyAlgo::Crc32c });
    ctx.record_write(0, UNIT as u64, 0, first);
    ctx.check_read(&buf, 0).unwrap();
    let later = VerifyCtx::new(VerifyMode::OnRead, Some(77), Some(m.clone()));
    later.record_write(0, UNIT as u64, 0, m.next_generation().unwrap());
    assert!(later.check_read(&buf, 0).is_err());
    assert!(later.check_read(&buf[..512], 0).is_err());
    m.generation.store(GEN_MASK, Ordering::Relaxed);
    assert!(m.next_generation().is_none());
}

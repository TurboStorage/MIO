//! Trimmed-block map for TRIM in the mix on rows that also read. A trim deallocates part of the test file, and a later
//! read of that part returns what the OS gives for a deallocated range (zeros from a Linux punched hole; Windows
//! FSCTL_FILE_LEVEL_TRIM does not promise the old data), so such a read is not a read of written data. The map says,
//! for each unit of the file, whether it was trimmed since it was last written, so those reads are counted apart and
//! the result carries a note. Reads of trimmed blocks are not errors.
//!
//! One map per row, shared by its workers (they draw offsets over the same range, so it is atomic) and by every pass of
//! the row (holes outlive a pass). Holes left by earlier rows are not in it (`earlier_rows_trimmed`).
use super::*;

/// One bit per unit of the test file: set when the unit was trimmed after its last write.
pub(super) struct TrimMap {
    unit: u64,
    units: u64,
    words: Vec<AtomicU64>,
}

impl TrimMap {
    /// A map over `size` bytes in units of `unit` bytes, nothing trimmed.
    pub(super) fn new(size: u64, unit: u64) -> Result<TrimMap, String> {
        if unit == 0 {
            return Err("the trimmed-block map needs a unit above 0 bytes".into());
        }
        // One bit per unit, no size ceiling. The words are reserved with a fallible allocation, so a map the machine cannot hold is
        // refused with its size instead of aborting the process.
        let units = size.div_ceil(unit);
        let words = units.div_ceil(64);
        let not_enough = || format!("not enough memory for the trimmed-block map: {} bytes needed", words.saturating_mul(8));
        let n = usize::try_from(words).map_err(|_| not_enough())?;
        let mut v: Vec<AtomicU64> = Vec::new();
        v.try_reserve_exact(n).map_err(|_| not_enough())?;
        v.resize_with(n, || AtomicU64::new(0));
        Ok(TrimMap { unit, units, words: v })
    }

    #[cfg(test)]
    pub(super) fn unit(&self) -> u64 {
        self.unit
    }

    /// Calls `f(word index, bit mask)` for the units `first..end` (end exclusive, clamped to the map).
    fn each_word(&self, first: u64, end: u64, mut f: impl FnMut(usize, u64)) {
        let end = end.min(self.units);
        let mut u = first;
        while u < end {
            let w = u / 64;
            let lo = u % 64;
            let hi = (end - w * 64).min(64); // exclusive bit bound inside this word
            let mask = if hi - lo == 64 { u64::MAX } else { ((1u64 << (hi - lo)) - 1) << lo };
            f(w as usize, mask);
            u = (w + 1) * 64;
        }
    }

    /// A trim of `len` bytes at `off`: every unit it touches is marked (a partly trimmed unit reads partly deallocated).
    pub(super) fn mark(&self, off: u64, len: u64) {
        if len == 0 {
            return;
        }
        let (first, end) = (off / self.unit, (off.saturating_add(len)).div_ceil(self.unit));
        self.each_word(first, end, |w, m| {
            self.words[w].fetch_or(m, Ordering::Relaxed);
        });
    }

    /// A write of `len` bytes at `off`: only the units it covers whole are written again.
    pub(super) fn clear(&self, off: u64, len: u64) {
        let (first, end) = (off.div_ceil(self.unit), off.saturating_add(len) / self.unit);
        self.each_word(first, end, |w, m| {
            self.words[w].fetch_and(!m, Ordering::Relaxed);
        });
    }

    /// Whether a read of `len` bytes at `off` touches any trimmed unit.
    pub(super) fn any(&self, off: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let (first, end) = (off / self.unit, (off.saturating_add(len)).div_ceil(self.unit));
        let mut hit = false;
        self.each_word(first, end, |w, m| {
            hit |= self.words[w].load(Ordering::Relaxed) & m != 0;
        });
        hit
    }
}

/// Windows reduces a file-level trim to whole pages of this size before passing it on.
const WINDOWS_TRIM_PAGE: u64 = 4096;

/// The part of a trim of `len` bytes at `off` that the OS deallocates, or None. Windows reduces FSCTL_FILE_LEVEL_TRIM
/// ranges to 4,096-byte page boundaries on x64 (Microsoft Learn, FSCTL_FILE_LEVEL_TRIM, Remarks), so only whole pages
/// inside the range are marked. A Linux punch-hole zeroes the whole range (partial blocks are zeroed), so all of it reads
/// as trimmed.
pub(super) fn os_trim_span(off: u64, len: u64, windows: bool) -> Option<(u64, u64)> {
    let end = off.saturating_add(len);
    let (start, end) = if windows { (off.div_ceil(WINDOWS_TRIM_PAGE) * WINDOWS_TRIM_PAGE, end / WINDOWS_TRIM_PAGE * WINDOWS_TRIM_PAGE) } else { (off, end) };
    (end > start).then(|| (start, end - start))
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Whether the row keeps a map: it trims in the mix and it reads.
pub(super) fn needs_map(spec: &TestSpec) -> bool {
    spec.trim_mix_pct.unwrap_or(0) > 0 && spec.read_pct > 0
}

/// The map's unit for a row: the largest size that divides the offset step (`active_range`), the block size and every size
/// line, so every trim, read and write of the row starts and ends on a unit edge.
pub(super) fn map_unit(spec: &TestSpec) -> u64 {
    let step = spec.align.unwrap_or(spec.bs).max(512);
    let mut u = gcd(step, spec.bs);
    for l in spec.size_mix.iter().flatten() {
        u = gcd(u, l.bs);
    }
    u
}

/// Why the row's map cannot be kept, or None (also None for a row that keeps no map).
pub(super) fn trim_map_refusal(spec: &TestSpec, size: u64) -> Option<String> {
    if !needs_map(spec) {
        return None;
    }
    TrimMap::new(size, map_unit(spec)).err().map(|e| format!("Refused: {}: TRIM in the mix on a row with reads counts the reads of trimmed blocks, and {e}. Use a smaller test file, a larger alignment, or a write-only row.", spec.name))
}

/// Whether a row before row `i` trims (TRIM percent, TRIM in the mix, or a TRIM step): its holes are not in row `i`'s map,
/// so row `i`'s count of reads of trimmed blocks may be low.
pub(super) fn earlier_rows_trimmed(tests: &[TestSpec], i: usize) -> bool {
    tests.iter().take(i).any(|t| t.effective_trim_space_pct().unwrap_or(0) > 0 || t.effective_trim_io_pct().unwrap_or(0) > 0 || t.is_trim_step())
}

/// Whether row `i` of `rows` (the list the run loop walks) carries FLAG_EARLIER_TRIMS_UNTRACKED: it reads, and an earlier row or
/// TRIM step deallocated blocks that its own map does not record. The map exists only for a TRIM-in-the-mix row, so the flag
/// cannot depend on it.
pub(super) fn flags_earlier_trims(rows: &[TestSpec], i: usize) -> bool {
    rows.get(i).is_some_and(|t| t.read_pct > 0) && earlier_rows_trimmed(rows, i)
}

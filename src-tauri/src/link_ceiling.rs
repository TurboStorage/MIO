//! `above_link_ceiling`: a drive cannot move more bytes per second than the link it is attached through carries. A row
//! whose read or write rate is above that line rate was served from a cache or from RAM, not from the drive, so the row is
//! flagged and never ranked (validity text: src/benchValidity.ts). Pure: no device, no clock.
//!
//! Ceilings are line rates after the link's encoding (8b/10b below 8 GT/s, 128b/130b from 8 GT/s), with no protocol
//! overhead taken off, so the flag fires only on rates the link cannot carry. The labels are the ones the probe and the
//! thermal snapshot already save (`ThermalSnapshot::link`). A label this module does not understand gives no ceiling, and
//! no ceiling means no flag: unknown is not a limit.

/// The flag written to a row's `flags`.
pub const FLAG_ABOVE_LINK_CEILING: &str = "above_link_ceiling";

/// Slack on the ceiling for the window's timing (bytes counted up to the window end, a clock tick). Two percent.
pub const LINK_SLACK: f64 = 1.02;

/// Ceiling in bytes per second of one link label, or None when the label names no speed this module knows.
///
/// Read from the current part of the label (before " (max ..."), which is the negotiated link:
/// - PCIe with a rate: "16.0 GT/s PCIe x4" (Linux sysfs), "PCIe Gen4 x4 (16 GT/s)" (manifest).
/// - PCIe with a generation: "PCIe 4.0 ×4" (Windows). Gen 1 to 5 only; Gen 6 and 64 GT/s are not accepted here.
/// - USB with a line rate: "USB 10 Gbps", "USB 5 Gbps (max 10 Gbps)", "USB4 (40 Gbps)". The raw line rate is the ceiling.
///   Not accepted (no ceiling): "SATA", "Thunderbolt", memory or RAM-disk labels, zero lanes, anything unparsable.
pub fn link_ceiling_bps(label: &str) -> Option<f64> {
    let cur = label.split(" (max").next()?.trim();
    if cur.is_empty() {
        return None;
    }
    if cur.starts_with("USB") {
        return usb_ceiling_bps(cur);
    }
    pcie_ceiling_bps(cur)
}

/// USB: the number right before "Gbps" in the current part, as raw line rate in bytes per second.
fn usb_ceiling_bps(cur: &str) -> Option<f64> {
    if !cur.contains("Gbps") {
        return None;
    }
    let head = cur.split("Gbps").next()?.trim_end().trim_end_matches('(').trim_end();
    let digits: String = head.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<String>().chars().rev().collect();
    let gbps: f64 = digits.parse().ok()?;
    (gbps > 0.0).then(|| gbps * 1e9 / 8.0)
}

/// PCIe: transfer rate per lane after encoding, times the lanes. The rate is the GT/s figure when the label has one,
/// else the generation ("PCIe 4.0", "PCIe Gen4") mapped to its rate. Gen 1-2 use 8b/10b; Gen 3-5 use 128b/130b.
fn pcie_ceiling_bps(cur: &str) -> Option<f64> {
    if !cur.contains("PCIe") {
        return None;
    }
    let is_x = |c: char| c == 'x' || c == '×';
    let at = cur.rfind(is_x)?;
    let lanes_digits: String = cur[at..].trim_start_matches(is_x).chars().take_while(|c| c.is_ascii_digit()).collect();
    let lanes = lanes_digits.parse::<u32>().ok().filter(|n| *n > 0)? as f64;
    let gts: f64 = if let Some(i) = cur.find("GT/s") {
        cur[..i].trim_end().rsplit(|c: char| c.is_whitespace() || c == '(').next()?.parse().ok()?
    } else {
        let after = cur.split("PCIe").nth(1)?.trim_start().trim_start_matches("Gen").trim_start();
        let gen_digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        match gen_digits.parse::<u32>().ok()? {
            1 => 2.5,
            2 => 5.0,
            3 => 8.0,
            4 => 16.0,
            5 => 32.0,
            _ => return None,
        }
    };
    let per_lane = if gts == 2.5 || gts == 5.0 {
        gts * 1e9 * 0.8 / 8.0
    } else if gts == 8.0 || gts == 16.0 || gts == 32.0 {
        gts * 1e9 * (128.0 / 130.0) / 8.0
    } else {
        return None;
    };
    Some(per_lane * lanes)
}

/// True when the row's read rate or its write rate (bytes over the measured window) is above the ceiling of the link.
/// `start_link` and `end_link` are the row's two thermal snapshot labels; when both parse, the higher ceiling is used
/// (the link was that fast at some point in the row). False when neither parses, or when the window is empty.
/// The row's `bytes_r`, `bytes_w` and `secs` are the kept pass's (run_passes keeps one pass's result), so one window.
#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN must be rejected here, and the negated comparison is what rejects it
pub fn above_link_ceiling(start_link: Option<&str>, end_link: Option<&str>, bytes_r: u64, bytes_w: u64, secs: f64) -> bool {
    if !(secs > 0.0) || !secs.is_finite() {
        return false;
    }
    let Some(ceiling) = [start_link, end_link].into_iter().flatten().filter_map(link_ceiling_bps).reduce(f64::max) else {
        return false;
    };
    let limit = ceiling * LINK_SLACK;
    bytes_r as f64 / secs > limit || bytes_w as f64 / secs > limit
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PCIe Gen4 x4 line rate: 16 GT/s x 128/130 / 8 bits per byte x 4 lanes.
    const GEN4_X4: f64 = 16.0e9 * (128.0 / 130.0) / 8.0 * 4.0;

    fn close(a: Option<f64>, b: f64) -> bool {
        a.is_some_and(|x| (x - b).abs() < 1.0)
    }

    #[test]
    fn pcie_labels_from_every_source_give_the_same_line_rate() {
        assert!(close(link_ceiling_bps("PCIe 4.0 ×4"), GEN4_X4), "Windows form");
        assert!(close(link_ceiling_bps("16.0 GT/s PCIe x4"), GEN4_X4), "Linux sysfs form");
        assert!(close(link_ceiling_bps("PCIe Gen4 x4 (16 GT/s)"), GEN4_X4), "manifest form");
        assert!(close(link_ceiling_bps("PCIe 4.0 ×4 (max 5.0 ×4)"), GEN4_X4), "below capable: the negotiated part counts");
    }

    #[test]
    fn pcie_gen3_and_gen2_use_the_right_encoding() {
        assert!(close(link_ceiling_bps("8.0 GT/s PCIe x4"), 8.0e9 * (128.0 / 130.0) / 8.0 * 4.0));
        assert!(close(link_ceiling_bps("2.5 GT/s PCIe x1"), 2.5e9 * 0.8 / 8.0), "8b/10b below 8 GT/s");
    }

    #[test]
    fn usb_labels_use_the_raw_line_rate_and_the_current_part() {
        assert!(close(link_ceiling_bps("USB 10 Gbps"), 10.0e9 / 8.0));
        assert!(close(link_ceiling_bps("USB 5 Gbps (max 10 Gbps)"), 5.0e9 / 8.0), "the first number is the current one");
        assert!(close(link_ceiling_bps("USB4 (40 Gbps)"), 40.0e9 / 8.0));
    }

    #[test]
    fn unknown_or_unverified_labels_give_no_ceiling() {
        for label in ["SATA", "Thunderbolt", "System RAM", "DDR4-3200", "", "PCIe 4.0 ×0", "PCIe 4.0 ×x", "PCIe 6.0 ×4", "64.0 GT/s PCIe x4", "Unknown"] {
            assert_eq!(link_ceiling_bps(label), None, "{label:?}");
        }
    }

    #[test]
    fn a_rate_above_the_line_rate_is_flagged_and_one_below_is_not() {
        assert!(above_link_ceiling(Some("PCIe 4.0 ×4"), None, 8_500_000_000, 0, 1.0), "8.5 GB/s over a 7.88 GB/s link");
        assert!(!above_link_ceiling(Some("PCIe 4.0 ×4"), None, 7_500_000_000, 0, 1.0), "7.5 GB/s is possible on Gen4 x4");
    }

    #[test]
    fn the_slack_absorbs_a_small_timing_error_but_not_a_real_excess() {
        let limit = GEN4_X4 * LINK_SLACK;
        assert!(!above_link_ceiling(Some("PCIe 4.0 ×4"), None, (limit * 0.999) as u64, 0, 1.0));
        assert!(above_link_ceiling(Some("PCIe 4.0 ×4"), None, (limit * 1.01) as u64, 0, 1.0));
    }

    #[test]
    fn each_direction_is_judged_alone_so_a_mixed_row_is_not_flagged_by_its_total() {
        // Full duplex: 5 GB/s read plus 5 GB/s write is 10 GB/s in total, but each direction is under the 7.88 GB/s line.
        assert!(!above_link_ceiling(Some("PCIe 4.0 ×4"), None, 5_000_000_000, 5_000_000_000, 1.0));
        assert!(above_link_ceiling(Some("PCIe 4.0 ×4"), None, 0, 9_000_000_000, 1.0), "a write over the line is flagged");
    }

    #[test]
    fn the_higher_ceiling_of_the_two_snapshots_is_used() {
        // A downtrained start (Gen3 x4) and a full end (Gen4 x4): 7.5 GB/s could have happened at the end.
        assert!(!above_link_ceiling(Some("PCIe 3.0 ×4"), Some("PCIe 4.0 ×4"), 7_500_000_000, 0, 1.0));
        assert!(above_link_ceiling(Some("PCIe 3.0 ×4"), Some("PCIe 4.0 ×4"), 9_000_000_000, 0, 1.0));
    }

    #[test]
    fn no_label_or_an_empty_window_gives_no_flag() {
        assert!(!above_link_ceiling(None, None, u64::MAX, u64::MAX, 1.0), "unknown link: no flag");
        assert!(!above_link_ceiling(Some("SATA"), None, u64::MAX, 0, 1.0), "SATA has no ceiling here");
        assert!(!above_link_ceiling(Some("PCIe 4.0 ×4"), None, 9_000_000_000, 0, 0.0), "an empty window is not a rate");
        assert!(!above_link_ceiling(Some("PCIe 4.0 ×4"), None, 9_000_000_000, 0, f64::NAN), "NaN window is not a rate");
    }

    #[test]
    fn usb_rate_over_its_line_rate_is_flagged() {
        assert!(above_link_ceiling(Some("USB 10 Gbps"), None, 1_300_000_000, 0, 1.0), "1.3 GB/s over a 1.25 GB/s link");
    }
}

//! Worker buffer placement: NUMA node, large pages and DiskSpd-style cache-line separation (`BenchConfig::numa`,
//! `large_pages`, `separate_buffers`). The arithmetic, the node resolution and the refusal rules are pure and tested on
//! every OS; the OS calls that map memory are in sys_unix.rs and sys_windows.rs.
use super::*;

/// Large page MapIO asks for: 2 MiB (x86-64 and ARM64 Linux huge pages; the usual Windows `GetLargePageMinimum`).
pub(super) const LARGE_PAGE: usize = 2 << 20;
/// Small page: the unit a normal mapping is rounded to.
pub(super) const SMALL_PAGE: usize = 4096;
/// Cache line the separation stride is built from. 64 bytes on every x86-64 and most ARM64 CPUs.
pub(super) const CACHE_LINE: usize = 64;
/// Bytes in one page-table entry (8 on x86-64 and ARM64).
const PTE_SIZE: usize = 8;

/// DiskSpd's PDE cache-line separation alignment, `(cache line / PTE size) * (page / PTE size) * page`: the span of
/// address space that one cache line of page-directory entries maps. With 64-byte lines and 4 KiB pages it is 16 MiB.
/// Source: DiskSpd `Util::GetBufferAlignmentSize` (Common/Common.h), read through its documented formula.
pub(super) fn separation_stride(cache_line: usize, page: usize) -> usize {
    (cache_line / PTE_SIZE) * (page / PTE_SIZE) * page
}

/// Rounds `x` up to a multiple of `a` (a power of two or any positive value).
pub(super) fn align_up(x: usize, a: usize) -> usize {
    x.div_ceil(a) * a
}

/// How one worker's buffers are placed. Default: MapIO's own heap allocation, exactly as before this setting existed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) struct BufPlan {
    /// The NUMA node the buffers are bound (Linux) or preferred on (Windows); None = no placement.
    pub(super) node: Option<u16>,
    /// Large pages (2 MiB) instead of 4 KiB pages.
    pub(super) large: bool,
    /// Each buffer starts on a `separation_stride` boundary (DiskSpd `-bs` style). Large pages already give every buffer its own
    /// page-directory entry, so the effective separation is off when `large` is on (`effective_separate`).
    pub(super) separate: bool,
}

impl BufPlan {
    /// The default plan: no node, small pages, no separation. Such a plan keeps the heap allocation.
    pub(super) fn is_default(self) -> bool {
        self.node.is_none() && !self.large && !self.separate
    }
    /// Separation that is actually applied to the mapping.
    pub(super) fn effective_separate(self) -> bool {
        self.separate && !self.large
    }
    /// The bytes one mapping of `len` usable bytes needs: rounded to the page unit, plus one separation stride when the start
    /// has to be moved onto its boundary.
    pub(super) fn mapping_len(self, len: usize) -> usize {
        if self.large {
            align_up(len, LARGE_PAGE)
        } else if self.effective_separate() {
            align_up(len, SMALL_PAGE) + separation_stride(CACHE_LINE, SMALL_PAGE)
        } else {
            align_up(len, SMALL_PAGE)
        }
    }
    /// The bytes one mapping of `len` usable bytes commits (the page unit it is rounded to). The separation stride is
    /// reserved address space only, never committed, so it is not counted here; large pages are committed whole.
    pub(super) fn committed_len(self, len: usize) -> usize {
        if self.large { align_up(len, LARGE_PAGE) } else { align_up(len, SMALL_PAGE) }
    }
    /// Offset of the usable start inside a mapping whose base address is `base`.
    pub(super) fn start_offset(self, base: usize) -> usize {
        if self.effective_separate() {
            let stride = separation_stride(CACHE_LINE, SMALL_PAGE);
            align_up(base, stride) - base
        } else {
            0
        }
    }
}

/// The node a placement resolves to on this machine. `local` is the drive's node when the OS names it; with one node
/// on the machine, that node. `device_node` is the drive's node as the OS reports it (-1 or None: not reported).
/// Refused with the reason when the node cannot be named.
pub(super) fn resolve_node(placement: NumaPlacement, nodes: &std::collections::BTreeMap<u16, Vec<Cpu>>, device_node: Option<i32>) -> Result<Option<u16>, String> {
    let known = || nodes.keys().map(|n| n.to_string()).collect::<Vec<_>>().join(", ");
    match placement {
        NumaPlacement::None => Ok(None),
        NumaPlacement::Node(n) if nodes.contains_key(&n) => Ok(Some(n)),
        NumaPlacement::Node(n) => Err(format!("numa node:{n} is not on this machine (nodes: {}).", known())),
        NumaPlacement::Local => {
            if nodes.len() == 1 {
                return Ok(nodes.keys().next().copied());
            }
            match device_node {
                Some(n) if n >= 0 && nodes.contains_key(&(n as u16)) => Ok(Some(n as u16)),
                _ => Err(format!("numa local: this machine has {} nodes and the drive's node is not reported; name the node with numa node:N (nodes: {}).", nodes.len(), known())),
            }
        }
    }
}

/// Checks a placement against the machine before any I/O. Returns the plan with its node resolved.
pub(super) fn check_plan(placement: NumaPlacement, large: bool, separate: bool, topology: Option<&Topology>, device_node: Option<i32>) -> Result<BufPlan, String> {
    let node = match placement {
        NumaPlacement::None => None,
        _ => {
            let t = topology.ok_or_else(|| "The processor layout was not read, so the NUMA placement cannot be checked.".to_string())?;
            if let Some(why) = &t.numa_error {
                return Err(format!("numa {}: {why}, so a node placement cannot be checked and is refused. Run with numa none.", placement.name()));
            }
            resolve_node(placement, &t.numa, device_node)?
        }
    };
    Ok(BufPlan { node, large, separate })
}

/// The device node for `local` (`sys::device_numa_node`): sysfs on Linux; SetupAPI on Windows. Read only for `local` on a
/// machine with more than one node (`placement_for_run`); every other placement does not need it.
pub(super) fn device_node_of(path: &Path) -> Option<i32> {
    sys::device_numa_node(path)
}

/// The NUMA value of the first device on a chain, from `start` up through its parents (at most `depth` devices): the value
/// the drive's device reports, or its nearest parent's. `numa_of` reads a device's node value; `parent_of` its parent.
#[cfg(any(windows, test))]
pub(super) fn first_numa_on_chain(start: u32, mut numa_of: impl FnMut(u32) -> Option<u32>, mut parent_of: impl FnMut(u32) -> Option<u32>, depth: usize) -> Option<i32> {
    let mut dev = start;
    for _ in 0..depth {
        if let Some(v) = numa_of(dev) {
            return Some(v as i32);
        }
        dev = parent_of(dev)?;
    }
    None
}

/// The NUMA node of a worker's pinned CPU, as the layout names it (None when not pinned or not named).
pub(super) fn pin_node(o: &Opts, pin: Option<Cpu>) -> Option<u16> {
    o.topology.as_deref()?.node_of(pin?)
}

/// The performance class of a worker's pinned CPU (None when not pinned).
pub(super) fn pin_class(o: &Opts, pin: Option<Cpu>) -> Option<u32> {
    let t = o.topology.as_deref()?;
    Some(t.class_of(pin?))
}

/// What a result records for its buffers: None for the default plan, else the node, "large" and "separated" as applied.
pub(super) fn placement_text(plan: BufPlan) -> Option<String> {
    placement_text_for(plan, cfg!(unix))
}

/// `placement_text` with the node's meaning given: a strict bind (Linux mbind) or a preference (Windows
/// VirtualAllocExNuma `nndPreferred`, which has no strict bind for ordinary allocations). The record says which.
pub(super) fn placement_text_for(plan: BufPlan, strict_node: bool) -> Option<String> {
    if plan.is_default() {
        return None;
    }
    let mut parts = Vec::new();
    if let Some(n) = plan.node {
        parts.push(if strict_node { format!("node:{n}") } else { format!("node:{n} (preferred)") });
    }
    if plan.large {
        parts.push("large".to_string());
    }
    if plan.effective_separate() {
        parts.push("separated".to_string());
    }
    Some(parts.join(", "))
}


/// Buffers one worker maps for a test: `qd` for the write requests in flight, `qd` more on a mixed row (a read buffer per
/// request), and one write source for `cdm_z` or dedupe. Mirrors what the worker maps (worker.rs `make_bufs`).
pub(super) fn buffers_per_worker(qd: usize, mixed: bool, zsource: bool) -> usize {
    qd * if mixed { 2 } else { 1 } + usize::from(zsource)
}

/// The buffers one test maps, and the committed length of each: (count, bytes each). Counts every worker's buffers.
pub(super) fn mapped_count(plan: BufPlan, spec: &TestSpec, pattern: &str) -> (usize, usize) {
    let qd = spec.qd.max(1) as usize;
    let threads = spec.threads.max(1) as usize;
    let mixed = spec.read_pct > 0 && spec.read_pct < 100;
    let zsource = pattern == "cdm_z" || spec.dedupe_pct.unwrap_or(0) > 0;
    (threads * buffers_per_worker(qd, mixed, zsource), plan.committed_len(spec.bs as usize))
}

/// Mapped buffers have no committed-bytes limit: a mapping the machine cannot make fails when it is made,
/// and `sys::map_buffer` names the failed call. The check stays in place so the placement is still reviewed before a run.
pub(super) fn check_mapped_totals(_plan: BufPlan, _tests: &[TestSpec], _pattern: &str) -> Result<(), String> {
    Ok(())
}

/// The placement of one run, checked before any file is created or opened: the machine has the node, large pages (when
/// asked) can be had, and the mapped buffers of every test fit the limit. `probe` is a path on the target's device, for
/// `local` (None when there is none).
pub(super) fn placement_for_run(placement: NumaPlacement, large: bool, separate: bool, topology: Option<&Topology>, probe: Option<&Path>, tests: &[TestSpec], pattern: &str) -> Result<BufPlan, String> {
    if large {
        sys::large_pages_available()?;
    }
    // The drive's node is looked up only when `local` has a choice to make (more than one node): other runs do not touch
    // the device at all.
    let device = if placement == NumaPlacement::Local && topology.is_some_and(|t| t.numa.len() > 1) { probe.and_then(device_node_of) } else { None };
    let plan = check_plan(placement, large, separate, topology, device)?;
    check_mapped_totals(plan, tests, pattern)?;
    // Map now, before the test file is written, the buffers each test will need, so a refused mapping (too few huge pages,
    // a node the kernel will not bind) fails here and not on the worker that runs out. Large pages map every buffer of the
    // largest test, since their pool is the scarce one; small pages map one (the rest would be thousands of calls for no
    // new information). Every probe mapping is released at once.
    if !plan.is_default() {
        if plan.large {
            check_large_node_pool(plan, tests, pattern)?;
            for spec in tests {
                let (count, each) = mapped_count(plan, spec, pattern);
                probe_count(count, || sys::map_buffer(plan, each).inspect(|m| { touch_first_byte(m.start); }), |m| sys::unmap_buffer(&m)).map_err(|e| format!("{}: {e}", spec.name))?;
            }
        } else {
            let m = sys::map_buffer(plan, SMALL_PAGE)?;
            sys::unmap_buffer(&m);
        }
    }
    Ok(plan)
}

/// Free 2 MiB pages in NUMA node `node`'s pool, read from `root` (the sysfs `node` directory). A huge page bound to a node
/// is taken from that node's own pool when it is first written: with too few there, the write raises SIGBUS and kills the
/// process. So the run checks its node's pool before any mapping, and does not rely on the machine-wide count.
#[cfg(any(test, target_os = "linux"))]
pub(super) fn node_pool_free(root: &Path, node: u16) -> Result<u64, String> {
    let path = root.join(format!("node{node}")).join("hugepages").join("hugepages-2048kB").join("free_hugepages");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("large pages on node {node}: its 2 MiB pool could not be read ({e})"))?;
    text.trim().parse::<u64>().map_err(|_| format!("large pages on node {node}: its 2 MiB pool file is not a number"))
}

/// Refuses a node-bound large-page run that needs more 2 MiB pages than its node has free (`need` is the most buffers any
/// one test maps at once).
#[cfg(any(test, target_os = "linux"))]
pub(super) fn check_node_pool(root: &Path, node: u16, need: usize) -> Result<(), String> {
    let free = node_pool_free(root, node)?;
    if free < need as u64 {
        return Err(format!(
            "large pages on node {node}: the run needs {need} free 2 MiB pages there, but the node has {free} free. Reserve pages on that node, or lower the queue depth or threads."
        ));
    }
    Ok(())
}

/// The per-node pool check for a node-bound large-page plan. Linux only: Windows large pages are not split by node.
#[cfg(unix)]
fn check_large_node_pool(plan: BufPlan, tests: &[TestSpec], pattern: &str) -> Result<(), String> {
    match plan.node {
        Some(n) if plan.large => {
            let need = tests.iter().map(|s| mapped_count(plan, s, pattern).0).max().unwrap_or(0);
            check_node_pool(Path::new("/sys/devices/system/node"), n, need)
        }
        _ => Ok(()),
    }
}

#[cfg(not(unix))]
fn check_large_node_pool(_plan: BufPlan, _tests: &[TestSpec], _pattern: &str) -> Result<(), String> {
    Ok(())
}

/// Writes one byte at the first usable byte of a probe mapping, so a page the kernel cannot supply is found here, while
/// the probe can still be refused, and not by a fault on a worker's first touch.
fn touch_first_byte(start: *mut u8) {
    // SAFETY: `start` is the first usable byte of a mapping that was just made and holds at least one byte.
    unsafe { start.write_volatile(0) };
}

/// Maps `count` buffers with `map`, then releases every one that was mapped with `unmap`, whether or not all of them
/// mapped. A failing mapping returns its error with how many of `count` could be mapped.
pub(super) fn probe_count<M>(count: usize, mut map: impl FnMut() -> Result<M, String>, mut unmap: impl FnMut(M)) -> Result<(), String> {
    let mut held = Vec::new();
    let mut failure = None;
    for i in 0..count {
        match map() {
            Ok(m) => held.push(m),
            Err(e) => {
                failure = Some(format!("{e} ({i} of {count} buffers could be mapped)"));
                break;
            }
        }
    }
    for m in held {
        unmap(m);
    }
    match failure {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// The NUMA node file of the nearest directory at or above `dir` (sysfs: the device's `numa_node`, from the block device
/// up through its controller and PCI bridges). The first file found decides; -1 is returned as is (not known).
#[cfg(any(test, target_os = "linux"))]
pub(super) fn numa_node_at_or_above(dir: &Path) -> Option<i32> {
    let mut at = dir.to_path_buf();
    loop {
        if let Ok(text) = std::fs::read_to_string(at.join("numa_node")) {
            return text.trim().parse::<i32>().ok();
        }
        if !at.pop() {
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpu(n: u32) -> Cpu {
        cpu_from_linux_id(n)
    }

    #[test]
    fn the_separation_stride_is_disk_spds_pde_cache_line_alignment() {
        assert_eq!(separation_stride(64, 4096), 16 << 20, "8 PTE pointers per line x 512 PTEs per page x 4 KiB");
        assert_eq!(separation_stride(128, 4096), 32 << 20, "a 128-byte line doubles it");
    }

    #[test]
    fn the_default_plan_is_the_heap_allocation() {
        assert!(BufPlan::default().is_default());
        assert!(!BufPlan { node: Some(0), ..Default::default() }.is_default());
        assert!(!BufPlan { large: true, ..Default::default() }.is_default());
        assert!(!BufPlan { separate: true, ..Default::default() }.is_default());
    }

    #[test]
    fn mapping_lengths_round_to_the_page_unit_and_add_one_stride_for_separation() {
        let stride = 16 << 20;
        assert_eq!(BufPlan::default().mapping_len(5000), 8192);
        assert_eq!(BufPlan { separate: true, ..Default::default() }.mapping_len(5000), 8192 + stride);
        assert_eq!(BufPlan { large: true, ..Default::default() }.mapping_len(5000), LARGE_PAGE);
        assert_eq!(BufPlan { large: true, separate: true, ..Default::default() }.mapping_len(5000), LARGE_PAGE, "large pages: no stride");
        assert!(!BufPlan { large: true, separate: true, ..Default::default() }.effective_separate());
    }

    #[test]
    fn the_separated_start_lands_on_a_stride_boundary_inside_the_mapping() {
        let stride = separation_stride(CACHE_LINE, SMALL_PAGE);
        let plan = BufPlan { separate: true, ..Default::default() };
        for base in [0x7f00_0000_1000usize, 0x7f00_0000_0000, 0x7fff_fff0_0000 + 4096] {
            let off = plan.start_offset(base);
            assert!(off < stride, "the start is within one stride of the base");
            assert_eq!((base + off) % stride, 0);
            let len = 64 << 10;
            assert!(off + len <= plan.mapping_len(len), "the usable bytes fit the mapping");
        }
        assert_eq!(BufPlan::default().start_offset(0x1234_5000), 0, "unseparated: the base is the start");
    }

    #[test]
    fn local_on_one_node_is_that_node_and_on_more_nodes_it_follows_the_drive() {
        let one = std::collections::BTreeMap::from([(0u16, vec![cpu(0)])]);
        assert_eq!(resolve_node(NumaPlacement::Local, &one, None), Ok(Some(0)), "one node: node 0, whatever the drive reports");
        let two = std::collections::BTreeMap::from([(0u16, vec![cpu(0)]), (1u16, vec![cpu(1)])]);
        assert_eq!(resolve_node(NumaPlacement::Local, &two, Some(1)), Ok(Some(1)));
        let err = resolve_node(NumaPlacement::Local, &two, None).unwrap_err();
        assert!(err.contains("not reported") && err.contains("node:N"), "the refusal names the fix: {err}");
        assert!(resolve_node(NumaPlacement::Local, &two, Some(-1)).is_err(), "-1 means the OS does not know");
        assert!(resolve_node(NumaPlacement::Local, &two, Some(7)).is_err(), "a node the machine does not have is not used");
    }

    #[test]
    fn a_named_node_must_exist_and_none_places_nothing() {
        let two = std::collections::BTreeMap::from([(0u16, vec![cpu(0)]), (1u16, vec![cpu(1)])]);
        assert_eq!(resolve_node(NumaPlacement::Node(1), &two, None), Ok(Some(1)));
        let err = resolve_node(NumaPlacement::Node(3), &two, None).unwrap_err();
        assert!(err.contains("node:3") && err.contains("0, 1"), "{err}");
        assert_eq!(resolve_node(NumaPlacement::None, &two, Some(1)), Ok(None));
    }

    #[test]
    fn a_placement_without_a_layout_is_refused_before_any_io() {
        let err = check_plan(NumaPlacement::Local, false, false, None, None).unwrap_err();
        assert!(err.contains("processor layout"), "{err}");
        assert_eq!(check_plan(NumaPlacement::None, true, true, None, None), Ok(BufPlan { node: None, large: true, separate: true }));
    }

    #[test]
    fn numa_placement_names_round_trip_and_reject_other_text() {
        for (text, value) in [("none", NumaPlacement::None), ("local", NumaPlacement::Local), ("node:3", NumaPlacement::Node(3))] {
            assert_eq!(NumaPlacement::parse(text), Some(value));
            assert_eq!(value.name(), text);
            let json = serde_json::to_value(value).unwrap();
            assert_eq!(json, serde_json::json!(text));
            assert_eq!(serde_json::from_value::<NumaPlacement>(json).unwrap(), value);
        }
        assert_eq!(NumaPlacement::parse("node:x"), None);
        assert_eq!(NumaPlacement::parse("Local"), None);
        assert!(serde_json::from_value::<NumaPlacement>(serde_json::json!("node")).is_err());
    }

    #[test]
    fn a_mapped_buffer_holds_data_and_starts_where_its_plan_says() {
        let len = 64 << 10;
        let stride = separation_stride(CACHE_LINE, SMALL_PAGE);
        for plan in [
            BufPlan { node: Some(0), ..Default::default() },
            BufPlan { separate: true, ..Default::default() },
            BufPlan { node: Some(0), separate: true, ..Default::default() },
        ] {
            let m = sys::map_buffer(plan, len).unwrap_or_else(|e| panic!("{plan:?}: {e}"));
            // SAFETY: `start..start+len` is inside the mapping just made, and nothing else uses it.
            let s = unsafe { std::slice::from_raw_parts_mut(m.start, len) };
            s.fill(0xA5);
            assert!(s.iter().all(|&b| b == 0xA5), "{plan:?}: the buffer keeps its bytes");
            if plan.effective_separate() {
                assert_eq!(m.start as usize % stride, 0, "{plan:?}: the start is on a stride boundary");
            }
            assert!(m.total >= plan.mapping_len(len));
            sys::unmap_buffer(&m);
        }
    }

    #[test]
    fn large_pages_are_granted_or_refused_with_a_reason_never_silently() {
        match sys::large_pages_available() {
            Ok(()) => {
                let m = sys::map_buffer(BufPlan { large: true, ..Default::default() }, 4096).unwrap_or_else(|e| panic!("large pages were granted but the mapping failed: {e}"));
                assert_eq!(m.total % LARGE_PAGE, 0, "a large-page mapping is whole large pages");
                sys::unmap_buffer(&m);
            }
            Err(e) => {
                assert!(e.starts_with("large pages refused"), "the refusal names large pages: {e}");
                assert!(placement_for_run(NumaPlacement::None, true, false, None, None, &[], "").is_err(), "the run is refused before any I/O");
            }
        }
    }

    #[test]
    fn a_leaked_worker_keeps_its_mapped_buffers_and_a_finished_one_releases_them() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let before = worker::UNMAPPED_BUFFERS.with(|c| c.get());
        let leak = std::sync::Arc::new(AtomicBool::new(true));
        let bufs = vec![Aligned::mapped(4096, BufPlan { node: Some(0), ..Default::default() }).unwrap()];
        drop(worker::IoMem::new(bufs, leak.clone()));
        assert_eq!(worker::UNMAPPED_BUFFERS.with(|c| c.get()), before, "a leaked worker's buffers are never freed");
        leak.store(false, Ordering::SeqCst);
        let bufs = vec![Aligned::mapped(4096, BufPlan { node: Some(0), ..Default::default() }).unwrap()];
        drop(worker::IoMem::new(bufs, leak));
        assert_eq!(worker::UNMAPPED_BUFFERS.with(|c| c.get()), before + 1, "a finished worker's mapping is released");
    }

    #[test]
    fn the_device_node_is_the_nearest_numa_node_file_above_the_device() {
        let base = crate::bench::test_root().join(format!("numa-walk-{}", std::process::id()));
        let leaf = base.join("pci0000-00").join("0000-00-1f.2").join("ata1").join("host0").join("block").join("sda");
        std::fs::create_dir_all(&leaf).unwrap();
        std::fs::write(base.join("pci0000-00").join("0000-00-1f.2").join("numa_node"), "1\n").unwrap();
        assert_eq!(numa_node_at_or_above(&leaf), Some(1), "the PCI device above the controller names node 1");
        std::fs::write(base.join("pci0000-00").join("0000-00-1f.2").join("numa_node"), "-1\n").unwrap();
        assert_eq!(numa_node_at_or_above(&leaf), Some(-1), "-1 is kept: the OS reports no node");
        std::fs::remove_dir_all(&base).unwrap();
    }

    fn spec_of(bs: u64, qd: u32, threads: u32, read_pct: u32) -> TestSpec {
        TestSpec { name: "t".into(), bs, qd, threads, read_pct, ..Default::default() }
    }

    #[test]
    fn the_mapped_total_counts_each_buffer_at_its_committed_size_and_has_no_up_front_limit() {
        let large = BufPlan { large: true, ..Default::default() };
        let small = BufPlan { node: Some(0), ..Default::default() };
        // 256 threads x 64 in flight x 2 MiB each = 32 GiB of large pages: no up-front limit; the mapping itself reports a failure.
        assert!(check_mapped_totals(large, &[spec_of(4096, 64, 256, 100)], "random").is_ok());
        assert_eq!(mapped_count(large, &spec_of(4096, 64, 256, 100), "random"), (16384, LARGE_PAGE));
        // The same count on small pages is 64 MiB: fine.
        assert!(check_mapped_totals(small, &[spec_of(4096, 64, 256, 100)], "random").is_ok());
        // A mixed row maps a read buffer per request too: 128 threads x 128 x 4 KiB (counted, with no limit to refuse it).
        assert_eq!(mapped_count(small, &spec_of(4096, 64, 128, 50), "random"), (16384, 4096));
        assert_eq!(mapped_count(small, &spec_of(1 << 20, 64, 256, 50), "random"), (32768, 1 << 20), "the read buffers count");
        // The cdm_z write source is one more buffer per worker.
        assert_eq!(mapped_count(small, &spec_of(4096, 1, 1, 100), "cdm_z"), (2, 4096));
        // Separation is reserved address space, not committed: it does not change the count.
        let sep = BufPlan { separate: true, ..Default::default() };
        assert_eq!(mapped_count(sep, &spec_of(4096, 1, 1, 100), "random"), (1, 4096));
        // Large pages commit whole 2 MiB pages: a 4 KiB buffer commits 2 MiB.
        assert_eq!(large.committed_len(4096), LARGE_PAGE);
        // The heap plan is not checked here (its allocation is fallible, `worker::Aligned::try_new`).
        assert!(check_mapped_totals(BufPlan::default(), &[spec_of(1 << 20, 4096, 256, 100)], "random").is_ok());
    }

    #[test]
    fn a_shortfall_in_the_full_buffer_count_is_found_before_the_run_and_everything_is_released() {
        use std::cell::Cell;
        let mapped = Cell::new(0usize);
        let released = Cell::new(0usize);
        // Five buffers wanted and the fourth mapping fails: the three that were mapped are all released, and the refusal says how far it got.
        let mut calls = 0usize;
        let r = probe_count(
            5,
            || {
                calls += 1;
                if calls == 4 {
                    return Err("large pages refused".to_string());
                }
                mapped.set(mapped.get() + 1);
                Ok(calls)
            },
            |_m: usize| released.set(released.get() + 1),
        );
        let err = r.unwrap_err();
        assert!(err.contains("3 of 5") && err.contains("large pages refused"), "{err}");
        assert_eq!((mapped.get(), released.get()), (3, 3));
        // When every buffer maps, all of them are released again.
        mapped.set(0);
        released.set(0);
        assert!(probe_count(4, || { mapped.set(mapped.get() + 1); Ok(()) }, |_| released.set(released.get() + 1)).is_ok());
        assert_eq!((mapped.get(), released.get()), (4, 4));
    }

    #[test]
    fn a_node_bound_huge_page_run_checks_that_node_s_own_pool_first() {
        let base = crate::bench::test_root().join(format!("node-pool-{}", std::process::id()));
        let dir = base.join("node1").join("hugepages").join("hugepages-2048kB");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("free_hugepages"), "0\n").unwrap();
        assert_eq!(node_pool_free(&base, 1), Ok(0), "node 1 has no free 2 MiB pages");
        let err = check_node_pool(&base, 1, 3).unwrap_err();
        assert!(err.contains("node 1") && err.contains("0 free") && err.contains("3"), "{err}");
        std::fs::write(dir.join("free_hugepages"), "5\n").unwrap();
        assert!(check_node_pool(&base, 1, 3).is_ok());
        assert!(check_node_pool(&base, 1, 6).is_err(), "more buffers than free pages is refused");
        let err = check_node_pool(&base, 2, 1).unwrap_err();
        assert!(err.contains("node 2") && err.contains("could not be read"), "a node with no pool file is refused with the reason: {err}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_drive_node_is_the_first_node_value_on_its_device_or_a_parent() {
        // A device with no node value, under a parent that has one (1): the parent's value is the drive's.
        let parent_of = |d: u32| -> Option<u32> {
            match d {
                10 => Some(11),
                11 => Some(12),
                _ => None,
            }
        };
        let numa_of = |d: u32| -> Option<u32> { if d == 11 { Some(1) } else { None } };
        assert_eq!(first_numa_on_chain(10, numa_of, parent_of, 8), Some(1));
        // The node value -1 (0xFFFFFFFF) is kept: the OS reports no node, and the caller refuses `local` with that.
        let minus_one = |d: u32| if d == 10 { Some(u32::MAX) } else { None };
        assert_eq!(first_numa_on_chain(10, minus_one, parent_of, 8), Some(-1));
        // No node value anywhere, or the chain is too long: None.
        assert_eq!(first_numa_on_chain(10, |_| None, parent_of, 8), None);
        assert_eq!(first_numa_on_chain(10, |_| None, |d| Some(d + 1), 4), None, "the depth limit ends a chain with no top");
    }

    #[test]
    fn a_failed_numa_query_refuses_node_placements_with_its_reason_and_none_still_runs() {
        let t = Topology { numa_error: Some("the NUMA layout could not be read (query failed)".into()), ..Default::default() };
        let err = check_plan(NumaPlacement::Local, false, false, Some(&t), None).unwrap_err();
        assert!(err.contains("could not be read") && err.contains("numa none"), "{err}");
        assert!(check_plan(NumaPlacement::Node(0), false, false, Some(&t), None).is_err(), "node:N is refused, not recorded as node 0");
        assert_eq!(check_plan(NumaPlacement::None, true, false, Some(&t), None), Ok(BufPlan { node: None, large: true, separate: false }));
    }

    #[test]
    fn the_record_says_whether_a_node_is_a_strict_bind_or_a_preference() {
        let p = BufPlan { node: Some(1), ..Default::default() };
        assert_eq!(placement_text_for(p, true).as_deref(), Some("node:1"), "Linux: mbind binds strictly");
        assert_eq!(placement_text_for(p, false).as_deref(), Some("node:1 (preferred)"), "Windows: a preference");
        let on_this_os = if cfg!(unix) { "node:1" } else { "node:1 (preferred)" };
        assert_eq!(placement_text(p).as_deref(), Some(on_this_os));
        assert_eq!(placement_text_for(BufPlan::default(), false), None, "the default plan records nothing");
    }

    #[test]
    fn a_read_buffer_is_written_on_every_page_before_the_run() {
        let len = 64 << 10;
        let mut b = worker::Aligned::mapped(len, BufPlan { node: Some(0), ..Default::default() }).unwrap();
        b.slice().fill(0xFF);
        worker::first_write_each_page(b.slice());
        assert!(b.slice().chunks(4096).all(|p| p[0] == 0), "every page's first byte is written");
        assert_eq!(b.slice()[1], 0xFF, "only the first byte of each page is written");
    }

    #[test]
    fn an_unknown_node_is_refused_at_the_plan_check_before_any_mapping() {
        let one = std::collections::BTreeMap::from([(0u16, vec![cpu(0)])]);
        let topo = Topology { numa: one, ..Default::default() };
        assert!(check_plan(NumaPlacement::Node(5), false, false, Some(&topo), None).is_err());
    }
}

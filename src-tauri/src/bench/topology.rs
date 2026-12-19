use super::*;

/// One logical processor: its processor group and its number in the group. Saved as "group:number".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cpu {
    pub group: u16,
    pub number: u8,
}
impl std::fmt::Display for Cpu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.group, self.number)
    }
}
impl Serialize for Cpu {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}
impl<'de> Deserialize<'de> for Cpu {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let (g, n) = s.split_once(':').ok_or_else(|| serde::de::Error::custom("expected group:number"))?;
        Ok(Cpu { group: g.parse().map_err(serde::de::Error::custom)?, number: n.parse().map_err(serde::de::Error::custom)? })
    }
}

/// The machine's physical cores, each with its logical processors (sorted).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Topology {
    pub(super) cores: Vec<Vec<Cpu>>,
    /// cache domains, each with its logical processors (sorted); empty if the cache layout was not read.
    pub(super) l3: Vec<Vec<Cpu>>,
    /// Performance class per logical processor, higher = more performance and less efficiency (Windows
    /// EfficiencyClass; Linux cpu_capacity, or 2 for cpu_core and 1 for cpu_atom on Intel hybrid parts). Empty when the
    /// layout names no classes: every CPU is then class 0 and the machine is not hybrid.
    pub(super) class: std::collections::BTreeMap<Cpu, u32>,
    /// NUMA nodes: node number to its logical processors (sorted). Node 0 holding every CPU when the layout names none.
    pub(super) numa: std::collections::BTreeMap<u16, Vec<Cpu>>,
    /// Why the NUMA layout could not be read (Windows: the RelationNumaNode query failed). Node placements are refused with
    /// this reason; plain pinning does not need the layout and still runs. None when the layout was read.
    pub(super) numa_error: Option<String>,
}

impl Topology {
    /// The performance class of a logical processor (0 when the layout names none).
    pub(super) fn class_of(&self, c: Cpu) -> u32 {
        self.class.get(&c).copied().unwrap_or(0)
    }
    /// True when at least two performance classes exist (a hybrid CPU: P and E cores).
    pub(super) fn is_hybrid(&self) -> bool {
        let mut classes = self.cores.iter().flatten().map(|&c| self.class_of(c));
        classes.next().is_some_and(|first| classes.any(|c| c != first))
    }
    /// The NUMA node that holds a logical processor, if the layout places it.
    pub(super) fn node_of(&self, c: Cpu) -> Option<u16> {
        self.numa.iter().find(|(_, cpus)| cpus.contains(&c)).map(|(&n, _)| n)
    }
    /// A copy narrowed to the logical processors of NUMA node `node`: cores, L3 domains and classes keep only those.
    pub(super) fn restricted_to_node(&self, node: u16) -> Topology {
        let keep: std::collections::BTreeSet<Cpu> = self.numa.get(&node).map(|v| v.iter().copied().collect()).unwrap_or_default();
        let narrow = |groups: &Vec<Vec<Cpu>>| -> Vec<Vec<Cpu>> {
            groups.iter().map(|g| g.iter().copied().filter(|c| keep.contains(c)).collect::<Vec<Cpu>>()).filter(|g| !g.is_empty()).collect()
        };
        Topology {
            cores: narrow(&self.cores),
            l3: narrow(&self.l3),
            class: self.class.iter().filter(|(c, _)| keep.contains(c)).map(|(&c, &v)| (c, v)).collect(),
            numa: std::collections::BTreeMap::from([(node, keep.iter().copied().collect())]),
            numa_error: self.numa_error.clone(),
        }
    }
}

// Layout of SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX / PROCESSOR_RELATIONSHIP / GROUP_AFFINITY, from winnt.h
// (Windows SDK 10.0.26100.0, checked 2026-11-22); asserted against the windows crate in `topology_record_layout`.
#[cfg(any(windows, test))]
pub(super) const SLPI_RELATIONSHIP: usize = 0; // LOGICAL_PROCESSOR_RELATIONSHIP (u32)
#[cfg(any(windows, test))]
pub(super) const SLPI_SIZE: usize = 4; // DWORD Size: the whole record, variable
#[cfg(any(windows, test))]
pub(super) const SLPI_PROCESSOR: usize = 8; // union { PROCESSOR_RELATIONSHIP Processor; ... }
#[cfg(any(windows, test))]
pub(super) const PR_GROUP_COUNT: usize = 22; // WORD GroupCount (after BYTE Flags, BYTE EfficiencyClass, BYTE Reserved[20])
#[cfg(any(windows, test))]
pub(super) const PR_GROUP_MASK: usize = 24; // GROUP_AFFINITY GroupMask[ANYSIZE_ARRAY]
#[cfg(any(windows, test))]
pub(super) const GA_SIZE: usize = std::mem::size_of::<usize>() + 8; // KAFFINITY Mask; WORD Group; WORD Reserved[3]
#[cfg(any(windows, test))]
pub(super) const GA_GROUP: usize = std::mem::size_of::<usize>();
#[cfg(any(windows, test))]
pub(super) const RELATION_PROCESSOR_CORE: u32 = 0;

/// Parses RelationProcessorCore records. Every length is checked; records of other kinds are skipped; a record that
/// runs past the buffer or is too short for what it claims is refused.
#[cfg(any(windows, test))]
pub(super) fn parse_cores(buf: &[u8]) -> Result<Topology, String> {
    let rd16 = |o: usize| u16::from_le_bytes([buf[o], buf[o + 1]]);
    let rd32 = |o: usize| u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
    let mut cores = Vec::new();
    let mut classes = std::collections::BTreeMap::new();
    let mut off = 0usize;
    while off < buf.len() {
        if buf.len() - off < SLPI_PROCESSOR {
            return Err(format!("processor layout record at byte {off} is cut short"));
        }
        let size = rd32(off + SLPI_SIZE) as usize;
        if size < SLPI_PROCESSOR || size > buf.len() - off {
            return Err(format!("processor layout record at byte {off} claims {size} bytes"));
        }
        if rd32(off + SLPI_RELATIONSHIP) == RELATION_PROCESSOR_CORE {
            let p = off + SLPI_PROCESSOR;
            if size < SLPI_PROCESSOR + PR_GROUP_MASK {
                return Err(format!("processor core record at byte {off} is too short"));
            }
            let groups = rd16(p + PR_GROUP_COUNT) as usize;
            if SLPI_PROCESSOR + PR_GROUP_MASK + groups * GA_SIZE > size {
                return Err(format!("processor core record at byte {off} lists {groups} groups that do not fit"));
            }
            let mut cpus = Vec::new();
            for g in 0..groups {
                let ga = p + PR_GROUP_MASK + g * GA_SIZE;
                let mut mask = [0u8; 8];
                mask[..GA_GROUP].copy_from_slice(&buf[ga..ga + GA_GROUP]);
                let mask = u64::from_le_bytes(mask);
                let group = rd16(ga + GA_GROUP);
                cpus.extend((0..64u8).filter(|b| mask >> b & 1 == 1).map(|number| Cpu { group, number }));
            }
            cpus.sort();
            if !cpus.is_empty() {
                // EfficiencyClass (BYTE at offset 1 of PROCESSOR_RELATIONSHIP): higher = more performance (Learn).
                let class = buf[p + PR_EFFICIENCY] as u32;
                classes.extend(cpus.iter().map(|&c| (c, class)));
                cores.push(cpus);
            }
        }
        off += size;
    }
    cores.sort();
    Ok(Topology { cores, class: classes, ..Default::default() })
}

#[cfg(any(windows, test))]
pub(super) const PR_EFFICIENCY: usize = 1; // BYTE EfficiencyClass (after BYTE Flags)
#[cfg(any(windows, test))]
pub(super) const RELATION_NUMA_NODE: u32 = 1;
/// RelationNumaNodeEx (LOGICAL_PROCESSOR_RELATIONSHIP 6, Windows 10 build 20348 and later): the same record, asked for with
/// "the full affinity", so a node whose processors span groups comes back whole. Checked against the windows crate on Windows.
#[cfg(any(windows, test))]
pub(super) const RELATION_NUMA_NODE_EX: u32 = 6;
#[cfg(any(windows, test))]
pub(super) const NR_NODE_NUMBER: usize = 0; // DWORD NodeNumber (NUMA_NODE_RELATIONSHIP, after the record header)
#[cfg(any(windows, test))]
pub(super) const NR_GROUP_COUNT: usize = 22; // WORD GroupCount (after DWORD NodeNumber and BYTE Reserved[18])
#[cfg(any(windows, test))]
pub(super) const NR_GROUP_MASK: usize = 24; // GROUP_AFFINITY GroupMask (inline, as for PROCESSOR_RELATIONSHIP)

/// Parses RelationNumaNode records into node number to logical processors. Same bounds rules as `parse_cores`. A node
/// with no processors (a memory-only node) is kept out.
#[cfg(any(windows, test))]
pub(super) fn parse_numa(buf: &[u8]) -> Result<std::collections::BTreeMap<u16, Vec<Cpu>>, String> {
    let rd16 = |o: usize| u16::from_le_bytes([buf[o], buf[o + 1]]);
    let rd32 = |o: usize| u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
    let mut nodes = std::collections::BTreeMap::new();
    let mut off = 0usize;
    while off < buf.len() {
        if buf.len() - off < SLPI_PROCESSOR {
            return Err(format!("NUMA record at byte {off} is cut short"));
        }
        let size = rd32(off + SLPI_SIZE) as usize;
        if size < SLPI_PROCESSOR || size > buf.len() - off {
            return Err(format!("NUMA record at byte {off} claims {size} bytes"));
        }
        if matches!(rd32(off + SLPI_RELATIONSHIP), RELATION_NUMA_NODE | RELATION_NUMA_NODE_EX) {
            let p = off + SLPI_PROCESSOR;
            if size < SLPI_PROCESSOR + NR_GROUP_MASK + GA_SIZE {
                return Err(format!("NUMA record at byte {off} is too short"));
            }
            let node = rd32(p + NR_NODE_NUMBER);
            let node = u16::try_from(node).map_err(|_| format!("NUMA node {node} is out of range"))?;
            let groups = (rd16(p + NR_GROUP_COUNT) as usize).max(1);
            if SLPI_PROCESSOR + NR_GROUP_MASK + groups * GA_SIZE > size {
                return Err(format!("NUMA record at byte {off} lists {groups} groups that do not fit"));
            }
            let mut cpus = Vec::new();
            for g in 0..groups {
                let ga = p + NR_GROUP_MASK + g * GA_SIZE;
                let mut mask = [0u8; 8];
                mask[..GA_GROUP].copy_from_slice(&buf[ga..ga + GA_GROUP]);
                let mask = u64::from_le_bytes(mask);
                let group = rd16(ga + GA_GROUP);
                cpus.extend((0..64u8).filter(|b| mask >> b & 1 == 1).map(|number| Cpu { group, number }));
            }
            cpus.sort();
            if !cpus.is_empty() {
                nodes.entry(node).or_insert_with(Vec::new).extend(cpus);
            }
        }
        off += size;
    }
    for v in nodes.values_mut() {
        v.sort();
        v.dedup();
    }
    Ok(nodes)
}

// CACHE_RELATIONSHIP (winnt.h, SDK 10.0.26100.0) inside a SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX record: BYTE Level
// @0, BYTE Associativity @1, WORD LineSize @2, DWORD CacheSize @4, PROCESSOR_CACHE_TYPE Type @8, BYTE Reserved[18],
// WORD GroupCount @30, GROUP_AFFINITY GroupMask(s) @32. Asserted in `cache_record_layout`.
#[cfg(windows)]
pub(super) const CR_LEVEL: usize = 0;
#[cfg(windows)]
pub(super) const CR_GROUP_COUNT: usize = 30;
#[cfg(windows)]
pub(super) const CR_GROUP_MASK: usize = 32;
#[cfg(windows)]
pub(super) const RELATION_CACHE: u32 = 2;

/// Parses RelationCache records into the L3 domains (each domain's logical processors, sorted). Same bounds rules as
/// `parse_cores`. A GroupCount of 0 (older Windows) means one GroupMask.
#[cfg(windows)]
pub(super) fn parse_l3(buf: &[u8]) -> Result<Vec<Vec<Cpu>>, String> {
    let rd16 = |o: usize| u16::from_le_bytes([buf[o], buf[o + 1]]);
    let rd32 = |o: usize| u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
    let mut out = Vec::new();
    let mut off = 0usize;
    while off < buf.len() {
        if buf.len() - off < SLPI_PROCESSOR {
            return Err(format!("cache record at byte {off} is cut short"));
        }
        let size = rd32(off + SLPI_SIZE) as usize;
        if size < SLPI_PROCESSOR || size > buf.len() - off {
            return Err(format!("cache record at byte {off} claims {size} bytes"));
        }
        if rd32(off + SLPI_RELATIONSHIP) == RELATION_CACHE {
            let p = off + SLPI_PROCESSOR;
            if size < SLPI_PROCESSOR + CR_GROUP_MASK + GA_SIZE {
                return Err(format!("cache record at byte {off} is too short"));
            }
            if buf[p + CR_LEVEL] == 3 {
                let groups = (rd16(p + CR_GROUP_COUNT) as usize).max(1);
                if SLPI_PROCESSOR + CR_GROUP_MASK + groups * GA_SIZE > size {
                    return Err(format!("cache record at byte {off} lists {groups} groups that do not fit"));
                }
                let mut cpus = Vec::new();
                for g in 0..groups {
                    let ga = p + CR_GROUP_MASK + g * GA_SIZE;
                    let mut mask = [0u8; 8];
                    mask[..GA_GROUP].copy_from_slice(&buf[ga..ga + GA_GROUP]);
                    let mask = u64::from_le_bytes(mask);
                    let group = rd16(ga + GA_GROUP);
                    cpus.extend((0..64u8).filter(|b| mask >> b & 1 == 1).map(|number| Cpu { group, number }));
                }
                cpus.sort();
                if !cpus.is_empty() {
                    out.push(cpus);
                }
            }
        }
        off += size;
    }
    out.sort();
    Ok(out)
}

/// The node table from the OS's answer to the NUMA query. Nodes named are used as they are. An answer that names no node
/// is one node holding every processor (a machine the OS reports no nodes for). A failed query is NOT turned into one
/// node: no table is made and the reason is kept, so node placements are refused rather than recorded as node 0.
#[cfg(any(windows, test))]
pub(super) fn numa_from_answer(answer: Result<Vec<u8>, String>, cpus: &[Cpu]) -> (std::collections::BTreeMap<u16, Vec<Cpu>>, Option<String>) {
    match answer.and_then(|b| parse_numa(&b)) {
        Ok(nodes) if !nodes.is_empty() => (nodes, None),
        Ok(_) => {
            let mut all = cpus.to_vec();
            all.sort();
            (std::collections::BTreeMap::from([(0u16, all)]), None)
        }
        Err(e) => (std::collections::BTreeMap::new(), Some(format!("the NUMA layout could not be read ({e})"))),
    }
}

/// The machine's processor layout: cores always, L3 domains when the cache query works (l3_local needs them).
#[cfg(windows)]
pub(super) fn read_topology() -> Result<Topology, String> {
    let mut t = sys::core_records().and_then(|b| parse_cores(&b))?;
    t.l3 = sys::cache_records().and_then(|b| parse_l3(&b)).unwrap_or_default();
    let cpus: Vec<Cpu> = t.cores.iter().flatten().copied().collect();
    let (numa, numa_error) = numa_from_answer(sys::numa_records(), &cpus);
    t.numa = numa;
    t.numa_error = numa_error;
    Ok(t)
}

#[cfg(unix)]
pub(super) fn read_topology() -> Result<Topology, String> {
    let allowed = sys::allowed_cpus();
    parse_linux_topology(Path::new("/sys/devices/system/cpu"), allowed.as_deref())
}

/// The logical CPU a start number names: the flat CPU ID on Unix, and processor group 0's CPU number on Windows (a start
/// above 255 names no such CPU there). A node-restricted run starts at a CPU of its own node instead (`run_affinity_plan`),
/// which is how a Windows node in group 1 or higher is reached.
fn start_target(start: u32, flat_linux_ids: bool) -> Option<Cpu> {
    if flat_linux_ids {
        Some(cpu_from_linux_id(start))
    } else {
        u8::try_from(start).ok().map(|number| Cpu { group: 0, number })
    }
}

/// The L3 domain that holds logical CPU `start` (flat CPU ID on Unix, group 0 on Windows), if known.
pub(super) fn l3_domain(t: &Topology, start: u32) -> Option<&Vec<Cpu>> {
    let target = start_target(start, cfg!(unix));
    t.l3.iter().find(|d| d.iter().any(|&c| Some(c) == target))
}

/// What `auto` does with a row of `threads` workers, and why (for the run record): Affinity::Auto = kept in the L3 domain
/// holding `start` (`auto_plan`), when the CPU has more than one L3 domain and the row has 2 or more workers that fit in
/// it; Affinity::None = left to the OS (one worker, one domain, too many workers, or no layout).
pub(super) fn auto_affinity(threads: usize, t: Option<&Topology>, start: u32) -> (Affinity, &'static str) {
    if threads < 2 {
        return (Affinity::None, "auto: not pinned (one worker cannot be split across L3 domains)");
    }
    let Some(t) = t else {
        return (Affinity::None, "auto: not pinned (the processor layout was not read)");
    };
    if t.l3.is_empty() {
        return (Affinity::None, "auto: not pinned (the L3 cache layout was not read)");
    }
    if t.l3.len() < 2 {
        return (Affinity::None, "auto: not pinned (one L3 cache domain on this CPU)");
    }
    match l3_domain(t, start) {
        None => (Affinity::None, "auto: not pinned (the start CPU is in no allowed L3 cache domain)"),
        Some(d) if threads > d.len() => (Affinity::None, "auto: not pinned (more workers than one L3 cache domain has CPUs)"),
        Some(_) => (Affinity::Auto, "auto: workers kept in one L3 cache domain, one per physical core first"),
    }
}

/// The pins of a row `auto` keeps in one L3 domain: the spread_cores order of the cores in the domain holding `start`
/// (one logical CPU per physical core, then the SMT siblings), worker i on the i-th. None when the start is in no domain.
pub(super) fn auto_plan(threads: usize, t: &Topology, start: u32) -> Option<Vec<Option<Cpu>>> {
    let d = l3_domain(t, start)?;
    let cores: Vec<Vec<Cpu>> = t.cores.iter().map(|c| c.iter().copied().filter(|x| d.contains(x)).collect::<Vec<_>>()).filter(|c| !c.is_empty()).collect();
    let order = spread_order(&cores);
    if order.is_empty() {
        return None;
    }
    Some((0..threads).map(|i| Some(order[i % order.len()])).collect())
}

/// l3_local with more workers than the start CPU's L3 domain has CPUs: workers wrap inside the domain and share CPUs.
pub(super) fn l3_oversubscribed(mode: Affinity, threads: usize, t: &Topology, start: u32) -> bool {
    mode == Affinity::L3Local && l3_domain(t, start).is_some_and(|d| threads > d.len())
}

/// The spread_cores order of some cores: the first logical processor of every core (sorted), then the second, and so on
/// (sorted within each pass). One thread per physical core before any SMT sibling, as DiskSpD -ac.
fn spread_order(cores: &[Vec<Cpu>]) -> Vec<Cpu> {
    let mut first: Vec<Cpu> = cores.iter().filter_map(|c| c.first().copied()).collect();
    first.sort();
    let mut rest: Vec<Cpu> = cores.iter().flat_map(|c| c.iter().skip(1).copied()).collect();
    rest.sort();
    first.extend(rest);
    first
}

/// The note a run records for a P/E mode on a CPU with one performance class: the order is then spread_cores.
pub(super) fn class_note(mode: Affinity, t: &Topology) -> Option<&'static str> {
    match mode {
        Affinity::PFirst | Affinity::EFirst if !t.is_hybrid() => Some("no P/E split on this CPU: the order is spread_cores"),
        _ => None,
    }
}

/// The plan for a start CPU `target` (None: the start names no CPU). `start` is the number the messages name.
fn affinity_plan_impl(mode: Affinity, threads: usize, t: &Topology, target: Option<Cpu>, start: u32) -> Result<Vec<Option<Cpu>>, String> {
    // For p_first and e_first: the length of the first class's part of `order`. A start CPU outside that part (the default
    // start 0 is a P CPU) does not rotate the order: the workers begin at the first CPU of the first class.
    let mut lead: Option<usize> = None;
    let order: Vec<Cpu> = match mode {
        // auto is resolved per row before a plan is made (`auto_affinity`); unresolved it pins nothing.
        Affinity::None | Affinity::Auto => return Ok(vec![None; threads]),
        Affinity::RoundRobin => {
            let mut all: Vec<Cpu> = t.cores.iter().flatten().copied().collect();
            all.sort();
            all
        }
        Affinity::SpreadCores => spread_order(&t.cores),
        Affinity::PFirst | Affinity::EFirst => {
            // One spread_cores order per performance class, the highest class first for p_first, the lowest for e_first.
            let mut classes: Vec<u32> = t.cores.iter().filter_map(|c| c.first().map(|&x| t.class_of(x))).collect();
            classes.sort_unstable();
            classes.dedup();
            if mode == Affinity::PFirst {
                classes.reverse();
            }
            let mut order = Vec::new();
            for class in classes {
                let of_class: Vec<Vec<Cpu>> = t.cores.iter().filter(|c| c.first().is_some_and(|&x| t.class_of(x) == class)).cloned().collect();
                order.extend(spread_order(&of_class));
                if lead.is_none() {
                    lead = Some(order.len());
                }
            }
            order
        }
        Affinity::Groups => {
            // Lists of each processor group, in group order; worker i takes the next CPU of group i mod G.
            let mut by_group: std::collections::BTreeMap<u16, Vec<Cpu>> = std::collections::BTreeMap::new();
            for c in t.cores.iter().flatten().copied() {
                by_group.entry(c.group).or_default().push(c);
            }
            let lists: Vec<Vec<Cpu>> = by_group.into_values().map(|mut v| {
                v.sort();
                v
            }).collect();
            let depth = lists.iter().map(Vec::len).max().unwrap_or(0);
            let mut order = Vec::new();
            for k in 0..depth {
                for list in &lists {
                    if let Some(&c) = list.get(k) {
                        order.push(c);
                    }
                }
            }
            order
        }
        Affinity::L3Local => match t.l3.iter().find(|d| d.iter().any(|&c| Some(c) == target)) {
            Some(d) => d.clone(),
            None if t.l3.is_empty() => return Err("The L3 cache layout could not be read, so l3_local pinning is not possible.".into()),
            None => return Err(format!("affinity_start {start} is in no allowed L3 cache domain.")),
        },
    };
    if order.is_empty() {
        return Err("No logical processors were found, so workers cannot be pinned.".into());
    }
    let found = order.iter().position(|&c| Some(c) == target).ok_or_else(|| {
        format!("affinity_start {start} is not in the allowed logical CPUs ({} available).", order.len())
    })?;
    let place = match lead {
        Some(n) if found >= n => 0,
        _ => found,
    };
    Ok((0..threads).map(|i| Some(order[(place + i) % order.len()])).collect())
}

/// Which logical CPU each of `threads` workers is pinned to (None = not pinned).
/// round_robin: worker i gets the i-th logical CPU in (group, number) order, wrapping (DiskSpd -ag:
/// `iThread % cpus`). spread_cores: the first logical CPU of every core first, then the remaining ones, wrapping.
/// `start` (BenchConfig::affinity_start) is a logical CPU number in processor group 0 (or flat CPU ID on Linux):
/// the plan begins at that CPU's place in the order and wraps, so worker i gets order[(place + i) mod n]. A start CPU
/// that is not available is refused (the test fails); any other start wraps. l3_local: the CPUs of the L3 cache domain
/// holding the start CPU, in number order from the start CPU, wrapping inside that domain (more workers than CPUs share
/// them: `l3_oversubscribed`); refused if the cache layout is unknown.
pub(super) fn affinity_plan(mode: Affinity, threads: usize, t: &Topology, start: u32) -> Result<Vec<Option<Cpu>>, String> {
    affinity_plan_impl(mode, threads, t, start_target(start, cfg!(unix)), start)
}

/// The pins of a run whose workers may be limited to one NUMA node. Without a node this is `affinity_plan`. With a node,
/// the order is the node's CPUs only; a start CPU that is not on the node (the default start 0 is on node 0 only) begins
/// the plan at the node's lowest CPU, so a node-restricted run is not refused by its default start. The node's CPUs can
/// sit in any processor group, so the start is compared as a whole `Cpu`, not as a number in group 0.
pub(super) fn run_affinity_plan(mode: Affinity, threads: usize, t: &Topology, start: u32, node: Option<u16>) -> Result<Vec<Option<Cpu>>, String> {
    let Some(n) = node else {
        return affinity_plan(mode, threads, t, start);
    };
    let scoped = t.restricted_to_node(n);
    let target = start_target(start, cfg!(unix)).filter(|x| scoped.cores.iter().flatten().any(|c| c == x));
    let target = match target {
        Some(x) => Some(x),
        None => match scoped.cores.iter().flatten().copied().min() {
            Some(first) => Some(first),
            None => return Err(format!("numa node:{n} has no logical processors, so workers cannot be pinned to it.")),
        },
    };
    affinity_plan_impl(mode, threads, &scoped, target, start)
}

/// System-wide CPU times (GetSystemTimes), 100 ns units; `kernel` includes idle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct SysTimes {
    pub(super) idle: u64,
    pub(super) kernel: u64,
    pub(super) user: u64,
}

/// Busy share of all CPUs between two samples, percent; None when no time passed.
pub(super) fn busy_pct(a: SysTimes, b: SysTimes) -> Option<f64> {
    let total = b.kernel.saturating_sub(a.kernel) + b.user.saturating_sub(a.user);
    if total == 0 {
        return None;
    }
    let idle = b.idle.saturating_sub(a.idle).min(total);
    Some((total - idle) as f64 * 100.0 / total as f64)
}

/// One /proc/stat CPU line (the counters after the label) as `SysTimes`: user + nice; system + irq + softirq, with idle
/// added so `kernel` includes idle the way GetSystemTimes reports it; idle + iowait. Guest time is already inside user.
/// Steal is not counted either as busy or in the total (Windows has no such counter). None when fewer than four counters
/// are there or any counter is not a number: a value is never guessed and a bad field never shifts the later ones.
/// Pure, so the Linux reader is tested from captured text on every OS.
#[allow(dead_code)] // read on Linux (and by tests on every OS); per-core values are not in a result field yet
pub(super) fn parse_cpu_counters(rest: &str) -> Option<SysTimes> {
    let v: Vec<u64> = rest.split_whitespace().map(|x| x.parse::<u64>().ok()).collect::<Option<Vec<u64>>>()?;
    if v.len() < 4 {
        return None;
    }
    let g = |i: usize| v.get(i).copied().unwrap_or(0);
    let idle = g(3).checked_add(g(4))?;
    let user = g(0).checked_add(g(1))?;
    let kernel = g(2).checked_add(g(5))?.checked_add(g(6))?.checked_add(idle)?;
    Some(SysTimes { idle, kernel, user })
}

/// The machine-wide "cpu " line of a /proc/stat text.
#[allow(dead_code)] // read on Linux (and by tests on every OS); per-core values are not in a result field yet
pub(super) fn parse_proc_stat_times(text: &str) -> Option<SysTimes> {
    text.lines().find_map(|l| l.strip_prefix("cpu ")).and_then(parse_cpu_counters)
}

/// Every "cpuN " line of a /proc/stat text, as (N, times) in file order. A line that is not a clean CPU line is dropped.
#[allow(dead_code)] // read on Linux (and by tests on every OS); per-core values are not in a result field yet
pub(super) fn parse_proc_stat_cores(text: &str) -> Vec<(u32, SysTimes)> {
    text.lines()
        .filter_map(|l| {
            let (label, rest) = l.split_once(char::is_whitespace)?;
            let n: u32 = label.strip_prefix("cpu")?.parse().ok()?;
            Some((n, parse_cpu_counters(rest)?))
        })
        .collect()
}

/// Busy share of each CPU between two reads, percent, for every CPU in the later read. None for a CPU with no earlier
/// read (hot-plugged), a counter that went backwards, or no time passed: a gap, never zero.
#[allow(dead_code)] // read on Linux (and by tests on every OS); per-core values are not in a result field yet
pub(super) fn busy_pct_per_core(prev: &[(u32, SysTimes)], cur: &[(u32, SysTimes)]) -> Vec<(u32, Option<f64>)> {
    cur.iter()
        .map(|(n, c)| {
            let v = prev.iter().find(|(p, _)| p == n).and_then(|(_, p)| {
                if c.idle < p.idle || c.kernel < p.kernel || c.user < p.user {
                    return None;
                }
                busy_pct(*p, *c)
            });
            (*n, v)
        })
        .collect()
}

/// Busy share of the machine between two samples with this process's own CPU time taken out (`own_a`/`own_b` are its
/// CPU totals in the same unit as `SysTimes`), percent; None when no time passed. Other programs' CPU only.
pub(super) fn busy_pct_others(a: SysTimes, b: SysTimes, own_a: u64, own_b: u64) -> Option<f64> {
    let total = b.kernel.saturating_sub(a.kernel) + b.user.saturating_sub(a.user);
    if total == 0 {
        return None;
    }
    let idle = b.idle.saturating_sub(a.idle).min(total);
    let busy = total - idle;
    let own = own_b.saturating_sub(own_a).min(busy);
    Some((busy - own) as f64 * 100.0 / total as f64)
}

pub fn cpu_from_linux_id(id: u32) -> Cpu {
    Cpu { group: (id / 256) as u16, number: (id % 256) as u8 }
}

pub fn linux_cpu_id(c: Cpu) -> u32 {
    (c.group as u32) * 256 + (c.number as u32)
}

/// Number of physical CPU cores available to this process (falls back to logical parallelism).
pub fn physical_core_count() -> usize {
    super::read_topology()
        .ok()
        .map(|t| t.cores.len())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1))
}

/// Resolves `(threads, qd)` for "Auto workers (physical cores)" mode: always uses `physical_cores`
/// workers (clamped `1..=256`) and distributes `target_oio` across them with `qd >= 1`.
pub fn resolve_auto_workers(target_oio: u32, physical_cores: usize) -> (u32, u32) {
    let threads = physical_cores.max(1) as u32;
    let qd = target_oio.max(1).div_ceil(threads).max(1);
    (threads, qd)
}

/// Parses a Linux kernel cpulist string such as `"0-3,6,256-258\n"` into sorted unique CPU IDs.
pub fn parse_cpu_list(raw: &str) -> Result<Vec<u32>, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let mut set = std::collections::BTreeSet::new();
    for part in s.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((a, b)) = p.split_once('-') {
            let start: u32 = a.trim().parse().map_err(|_| format!("invalid CPU range start '{a}'"))?;
            let end: u32 = b.trim().parse().map_err(|_| format!("invalid CPU range end '{b}'"))?;
            if start > end {
                return Err(format!("inverted CPU range '{p}'"));
            }
            if end - start > 65_536 {
                return Err(format!("CPU range '{p}' exceeds sanity limit"));
            }
            for id in start..=end {
                set.insert(id);
            }
        } else {
            let id: u32 = p.parse().map_err(|_| format!("invalid CPU number '{p}'"))?;
            set.insert(id);
        }
    }
    Ok(set.into_iter().collect())
}

/// Reads Linux core (SMT sibling) and L3 cache topology from `sys_cpu_root` (`/sys/devices/system/cpu`),
/// optionally intersected with an allowed CPU mask (`sched_getaffinity` / cgroup cpuset).
#[cfg_attr(not(unix), allow(dead_code))]
pub(super) fn parse_linux_topology(sys_cpu_root: &Path, allowed_cpus: Option<&[u32]>) -> Result<Topology, String> {
    let mut online: Vec<u32> = match std::fs::read_to_string(sys_cpu_root.join("online")) {
        Ok(text) => parse_cpu_list(&text)?,
        Err(_) => {
            let mut found = Vec::new();
            let rd = std::fs::read_dir(sys_cpu_root)
                .map_err(|e| format!("Could not read {}: {e}", sys_cpu_root.display()))?;
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(rest) = name.strip_prefix("cpu") {
                    if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                        if let Ok(id) = rest.parse::<u32>() {
                            let is_off = std::fs::read_to_string(entry.path().join("online"))
                                .ok()
                                .is_some_and(|v| v.trim() == "0");
                            if !is_off {
                                found.push(id);
                            }
                        }
                    }
                }
            }
            found.sort_unstable();
            found.dedup();
            found
        }
    };

    if let Some(mask) = allowed_cpus {
        let allowed_set: std::collections::BTreeSet<u32> = mask.iter().copied().collect();
        online.retain(|id| allowed_set.contains(id));
    }
    if online.is_empty() {
        return Err("No allowed online CPUs found in Linux sysfs topology.".into());
    }
    let online_set: std::collections::BTreeSet<u32> = online.iter().copied().collect();

    let mut core_groups: std::collections::BTreeSet<Vec<u32>> = std::collections::BTreeSet::new();
    let mut l3_groups: std::collections::BTreeSet<Vec<u32>> = std::collections::BTreeSet::new();

    for &id in &online {
        let cpu_dir = sys_cpu_root.join(format!("cpu{id}"));
        let sib_raw = std::fs::read_to_string(cpu_dir.join("topology/thread_siblings_list"))
            .or_else(|_| std::fs::read_to_string(cpu_dir.join("topology/core_cpus_list")))
            .ok();
        let mut core_ids: Vec<u32> = match sib_raw {
            Some(ref raw) => parse_cpu_list(raw)?
                .into_iter()
                .filter(|c| online_set.contains(c))
                .collect(),
            None => vec![id],
        };
        if core_ids.is_empty() {
            core_ids.push(id);
        }
        core_ids.sort_unstable();
        core_ids.dedup();
        core_groups.insert(core_ids);

        if let Ok(rd) = std::fs::read_dir(cpu_dir.join("cache")) {
            for entry in rd.flatten() {
                let p = entry.path();
                let is_l3 = std::fs::read_to_string(p.join("level"))
                    .ok()
                    .is_some_and(|s| s.trim() == "3");
                if !is_l3 {
                    continue;
                }
                if let Ok(shared_raw) = std::fs::read_to_string(p.join("shared_cpu_list")) {
                    let mut dom: Vec<u32> = parse_cpu_list(&shared_raw)?
                        .into_iter()
                        .filter(|c| online_set.contains(c))
                        .collect();
                    dom.sort_unstable();
                    dom.dedup();
                    if !dom.is_empty() {
                        l3_groups.insert(dom);
                    }
                }
            }
        }
    }

    let cores: Vec<Vec<Cpu>> = core_groups
        .into_iter()
        .map(|g| g.into_iter().map(cpu_from_linux_id).collect())
        .collect();
    let l3: Vec<Vec<Cpu>> = l3_groups
        .into_iter()
        .map(|g| g.into_iter().map(cpu_from_linux_id).collect())
        .collect();

    // Performance classes: cpu_capacity where the kernel exports it (ARM, and some x86 kernels); otherwise the Intel
    // hybrid split (cpu_core = 2, cpu_atom = 1) from the devices tree next to /sys/devices/system. Neither: no classes.
    let mut class = std::collections::BTreeMap::new();
    for &id in &online {
        if let Some(c) = std::fs::read_to_string(sys_cpu_root.join(format!("cpu{id}/cpu_capacity")))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
        {
            class.insert(cpu_from_linux_id(id), c);
        }
    }
    if class.is_empty() {
        if let Some(devices) = sys_cpu_root.parent().and_then(|p| p.parent()) {
            for (dir, value) in [("cpu_atom", 1u32), ("cpu_core", 2u32)] {
                if let Ok(raw) = std::fs::read_to_string(devices.join(dir).join("cpus")) {
                    for id in parse_cpu_list(&raw)? {
                        if online_set.contains(&id) {
                            class.insert(cpu_from_linux_id(id), value);
                        }
                    }
                }
            }
        }
    }

    // NUMA nodes: <system>/node/node<N>/cpulist. One node holding every online CPU when the kernel shows none.
    let mut numa: std::collections::BTreeMap<u16, Vec<Cpu>> = std::collections::BTreeMap::new();
    if let Some(nodes) = sys_cpu_root.parent().map(|p| p.join("node")) {
        if let Ok(rd) = std::fs::read_dir(&nodes) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(n) = name.strip_prefix("node").and_then(|r| r.parse::<u16>().ok()) else { continue };
                if let Ok(raw) = std::fs::read_to_string(entry.path().join("cpulist")) {
                    let cpus: Vec<Cpu> = parse_cpu_list(&raw)?
                        .into_iter()
                        .filter(|id| online_set.contains(id))
                        .map(cpu_from_linux_id)
                        .collect();
                    if !cpus.is_empty() {
                        numa.entry(n).or_default().extend(cpus);
                    }
                }
            }
        }
    }
    if numa.is_empty() {
        numa.insert(0, online.iter().map(|&id| cpu_from_linux_id(id)).collect());
    }
    for v in numa.values_mut() {
        v.sort();
        v.dedup();
    }
    Ok(Topology { cores, l3, class, numa, numa_error: None })
}

#[cfg(test)]
pub(super) fn affinity_plan_linux(mode: Affinity, threads: usize, t: &Topology, start: u32) -> Result<Vec<Option<Cpu>>, String> {
    affinity_plan_impl(mode, threads, t, start_target(start, true), start)
}

#[cfg(test)]
mod class_and_node_tests {
    use super::*;

    /// A Windows SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX record for a core or a NUMA node, laid out as winnt.h has it
    /// (asserted against the windows crate in checks::topology_record_layout): header, then the relationship body.
    fn record(relation: u32, class_or_node: u32, groups: &[(u16, u64)]) -> Vec<u8> {
        let size = SLPI_PROCESSOR + PR_GROUP_MASK + groups.len() * GA_SIZE;
        let mut b = vec![0u8; size];
        b[0..4].copy_from_slice(&relation.to_le_bytes());
        b[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        let p = SLPI_PROCESSOR;
        if relation == RELATION_PROCESSOR_CORE {
            b[p + PR_EFFICIENCY] = class_or_node as u8;
        } else {
            b[p + NR_NODE_NUMBER..p + NR_NODE_NUMBER + 4].copy_from_slice(&class_or_node.to_le_bytes());
        }
        let count_at = if relation == RELATION_PROCESSOR_CORE { PR_GROUP_COUNT } else { NR_GROUP_COUNT };
        let mask_at = if relation == RELATION_PROCESSOR_CORE { PR_GROUP_MASK } else { NR_GROUP_MASK };
        b[p + count_at..p + count_at + 2].copy_from_slice(&(groups.len() as u16).to_le_bytes());
        for (i, (group, mask)) in groups.iter().enumerate() {
            let ga = p + mask_at + i * GA_SIZE;
            b[ga..ga + 8].copy_from_slice(&mask.to_le_bytes());
            b[ga + GA_GROUP..ga + GA_GROUP + 2].copy_from_slice(&group.to_le_bytes());
        }
        b
    }

    #[test]
    fn windows_core_records_carry_the_efficiency_class_per_logical_processor() {
        let mut buf = record(RELATION_PROCESSOR_CORE, 1, &[(0, 0b11)]);
        buf.extend(record(RELATION_PROCESSOR_CORE, 0, &[(0, 0b100)]));
        let t = parse_cores(&buf).unwrap();
        assert_eq!(t.class_of(Cpu { group: 0, number: 1 }), 1, "a P core: higher class");
        assert_eq!(t.class_of(Cpu { group: 0, number: 2 }), 0, "an E core: class 0");
        assert!(t.is_hybrid());
    }

    #[test]
    fn one_efficiency_class_is_not_hybrid() {
        let mut buf = record(RELATION_PROCESSOR_CORE, 0, &[(0, 0b1)]);
        buf.extend(record(RELATION_PROCESSOR_CORE, 0, &[(0, 0b10)]));
        assert!(!parse_cores(&buf).unwrap().is_hybrid());
    }

    #[test]
    fn a_failed_numa_query_is_kept_and_refuses_node_placements_instead_of_becoming_one_node() {
        let cpus: Vec<Cpu> = (0..4).map(|n| Cpu { group: 0, number: n }).collect();
        // The query failed: no node table is invented, and the reason is kept for the placement check.
        let (nodes, err) = numa_from_answer(Err("RelationNumaNode failed".into()), &cpus);
        assert!(nodes.is_empty(), "no node table is invented");
        assert!(err.as_deref().is_some_and(|e| e.contains("RelationNumaNode failed")), "{err:?}");
        // The query worked and named no nodes: one node holding every processor, as on a single-node machine.
        let (nodes, err) = numa_from_answer(Ok(Vec::new()), &cpus);
        assert_eq!(nodes.get(&0), Some(&cpus));
        assert!(err.is_none());
        // Nodes named: they are used as they are.
        let mut buf = record(RELATION_NUMA_NODE, 0, &[(0, 0b11)]);
        buf.extend(record(RELATION_NUMA_NODE, 1, &[(0, 0b1100)]));
        let (nodes, err) = numa_from_answer(Ok(buf), &cpus);
        assert_eq!(nodes.len(), 2);
        assert!(err.is_none());
    }

    #[test]
    fn the_extended_numa_relation_is_read_with_the_same_layout() {
        // RelationNumaNodeEx (6) records carry the same NUMA_NODE_RELATIONSHIP layout; a node spanning two groups comes back whole.
        let buf = record(RELATION_NUMA_NODE_EX, 0, &[(0, 0b1111), (1, 0b11)]);
        let nodes = parse_numa(&buf).unwrap();
        assert_eq!(nodes.get(&0).map(Vec::len), Some(6), "the node's processors in both groups");
    }

    #[cfg(windows)]
    #[test]
    fn the_extended_numa_relation_value_is_the_sdk_value() {
        assert_eq!(RELATION_NUMA_NODE_EX as i32, windows::Win32::System::SystemInformation::RelationNumaNodeEx.0);
    }

    #[test]
    fn windows_numa_records_split_processors_by_node_and_group() {
        let mut buf = record(RELATION_NUMA_NODE, 0, &[(0, 0b1111)]);
        buf.extend(record(RELATION_NUMA_NODE, 1, &[(1, 0b11)]));
        let nodes = parse_numa(&buf).unwrap();
        assert_eq!(nodes.get(&0), Some(&vec![Cpu { group: 0, number: 0 }, Cpu { group: 0, number: 1 }, Cpu { group: 0, number: 2 }, Cpu { group: 0, number: 3 }]));
        assert_eq!(nodes.get(&1), Some(&vec![Cpu { group: 1, number: 0 }, Cpu { group: 1, number: 1 }]));
    }

    #[test]
    fn numa_record_with_a_group_count_past_the_buffer_is_refused() {
        let mut buf = record(RELATION_NUMA_NODE, 0, &[(0, 0b1)]);
        buf[8 + NR_GROUP_COUNT] = 9;
        assert!(parse_numa(&buf).is_err());
    }

    #[test]
    fn linux_two_node_fixture_reads_nodes_and_capacity_classes() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_cpu/numa_2node/system/cpu");
        let t = parse_linux_topology(&root, None).unwrap();
        assert_eq!(t.numa.keys().copied().collect::<Vec<u16>>(), vec![0, 1]);
        assert_eq!(t.node_of(cpu_from_linux_id(5)), Some(1));
        assert_eq!(t.node_of(cpu_from_linux_id(2)), Some(0));
        assert_eq!(t.class_of(cpu_from_linux_id(0)), 1024);
        assert_eq!(t.class_of(cpu_from_linux_id(7)), 512);
        assert!(t.is_hybrid());
        let node1 = t.restricted_to_node(1);
        let ids: Vec<u32> = node1.cores.iter().flatten().map(|&c| linux_cpu_id(c)).collect();
        assert_eq!(ids, vec![4, 5, 6, 7], "restricting to node 1 keeps only its CPUs");
    }

    #[test]
    fn intel_hybrid_fixture_classes_come_from_the_cpu_core_and_cpu_atom_lists() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_cpu/intel_hybrid/system/cpu");
        let t = parse_linux_topology(&root, None).unwrap();
        assert_eq!(t.class_of(cpu_from_linux_id(0)), 2, "cpu_core is the higher class");
        assert_eq!(t.class_of(cpu_from_linux_id(3)), 1, "cpu_atom is the lower class");
        assert!(t.is_hybrid());
        assert_eq!(t.numa.len(), 1, "no node directory: one node holding every CPU");
        assert_eq!(t.numa[&0].len(), 4);
    }

    fn synthetic(cores: Vec<Vec<u32>>, classes: &[(u32, u32)]) -> Topology {
        Topology {
            cores: cores.into_iter().map(|c| c.into_iter().map(cpu_from_linux_id).collect()).collect(),
            class: classes.iter().map(|&(id, v)| (cpu_from_linux_id(id), v)).collect(),
            ..Default::default()
        }
    }

    fn ids(plan: Vec<Option<Cpu>>) -> Vec<u32> {
        plan.into_iter().map(|c| linux_cpu_id(c.unwrap())).collect()
    }

    #[test]
    fn p_first_takes_the_high_class_cores_first_and_e_first_the_low_class() {
        // Two P cores with SMT (0-1, 2-3) and four E cores (4..7), no SMT.
        let classes = [(0, 2), (1, 2), (2, 2), (3, 2), (4, 1), (5, 1), (6, 1), (7, 1)];
        let t = synthetic(vec![vec![0, 1], vec![2, 3], vec![4], vec![5], vec![6], vec![7]], &classes);
        assert!(t.is_hybrid());
        assert_eq!(ids(affinity_plan(Affinity::PFirst, 8, &t, 0).unwrap()), vec![0, 2, 1, 3, 4, 5, 6, 7], "P firsts, P SMT, then E");
        assert_eq!(ids(affinity_plan(Affinity::EFirst, 8, &t, 4).unwrap()), vec![4, 5, 6, 7, 0, 2, 1, 3], "E cores, then P");
        assert_eq!(class_note(Affinity::PFirst, &t), None);
    }

    #[test]
    fn p_and_e_first_take_their_class_first_at_the_default_start_cpu_zero() {
        // The default Start CPU is 0, which is a P CPU. e_first must still fill the E cores first, and p_first the P cores.
        let classes = [(0, 2), (1, 2), (2, 2), (3, 2), (4, 1), (5, 1), (6, 1), (7, 1)];
        let t = synthetic(vec![vec![0, 1], vec![2, 3], vec![4], vec![5], vec![6], vec![7]], &classes);
        assert_eq!(ids(affinity_plan(Affinity::EFirst, 8, &t, 0).unwrap()), vec![4, 5, 6, 7, 0, 2, 1, 3], "e_first at start 0");
        assert_eq!(ids(affinity_plan(Affinity::PFirst, 8, &t, 0).unwrap()), vec![0, 2, 1, 3, 4, 5, 6, 7], "p_first at start 0");
        assert_eq!(ids(affinity_plan(Affinity::EFirst, 2, &t, 2).unwrap()), vec![4, 5], "a start outside the E class begins at its first CPU");
    }

    #[test]
    fn a_node_restricted_run_starts_on_its_own_cpus_in_any_group() {
        // Node 0 = group 0 CPUs 0..3, node 1 = group 1 CPUs 0..3 (a Windows machine with more than 64 processors).
        let g0: Vec<Cpu> = (0..4).map(|n| Cpu { group: 0, number: n }).collect();
        let g1: Vec<Cpu> = (0..4).map(|n| Cpu { group: 1, number: n }).collect();
        let numa = std::collections::BTreeMap::from([(0u16, g0.clone()), (1u16, g1.clone())]);
        let t = Topology { cores: g0.iter().chain(g1.iter()).map(|&c| vec![c]).collect(), numa, ..Default::default() };
        let on1 = run_affinity_plan(Affinity::RoundRobin, 4, &t, 0, Some(1)).unwrap();
        assert_eq!(on1, g1.iter().map(|&c| Some(c)).collect::<Vec<_>>(), "node 1 with the default start 0 runs on node 1's CPUs");
        let on0 = run_affinity_plan(Affinity::RoundRobin, 4, &t, 2, Some(0)).unwrap();
        assert_eq!(on0, vec![Some(g0[2]), Some(g0[3]), Some(g0[0]), Some(g0[1])], "a start on the node wraps inside the node");
        assert!(run_affinity_plan(Affinity::RoundRobin, 2, &t, 0, None).is_ok());
        let empty = Topology { numa: std::collections::BTreeMap::from([(0u16, g0.clone()), (5u16, vec![])]), ..t.clone() };
        let err = run_affinity_plan(Affinity::RoundRobin, 2, &empty, 0, Some(5)).unwrap_err();
        assert!(err.contains("no logical processors"), "{err}");
    }

    #[test]
    fn p_and_e_first_equal_spread_cores_on_a_cpu_with_one_class() {
        let t = synthetic(vec![vec![0, 1], vec![2, 3], vec![4]], &[]);
        let spread = affinity_plan(Affinity::SpreadCores, 5, &t, 0).unwrap();
        assert_eq!(affinity_plan(Affinity::PFirst, 5, &t, 0).unwrap(), spread);
        assert_eq!(affinity_plan(Affinity::EFirst, 5, &t, 0).unwrap(), spread);
        assert!(class_note(Affinity::PFirst, &t).is_some(), "the run records that the mode is spread_cores here");
        assert!(class_note(Affinity::RoundRobin, &t).is_none());
    }

    #[test]
    fn groups_spans_every_processor_group_in_turn() {
        let cpu = |group: u16, number: u8| Cpu { group, number };
        let t = Topology {
            cores: vec![vec![cpu(0, 0)], vec![cpu(0, 1)], vec![cpu(1, 0)], vec![cpu(1, 1)], vec![cpu(1, 2)]],
            ..Default::default()
        };
        let plan = affinity_plan(Affinity::Groups, 5, &t, 0).unwrap();
        assert_eq!(plan, vec![Some(cpu(0, 0)), Some(cpu(1, 0)), Some(cpu(0, 1)), Some(cpu(1, 1)), Some(cpu(1, 2))]);
        let rr = affinity_plan(Affinity::RoundRobin, 5, &t, 0).unwrap();
        assert_ne!(plan, rr, "round_robin fills group 0 first; groups alternates");
    }

    #[test]
    fn a_layout_with_no_class_files_is_not_hybrid() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux_cpu/hybrid_pe");
        let t = parse_linux_topology(&root, None).unwrap();
        assert!(t.class.is_empty());
        assert!(!t.is_hybrid());
    }
}

#[cfg(test)]
mod linux_topology_tests {
    use super::*;

    fn cpu_fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/linux_cpu")
            .join(name)
    }

    #[test]
    fn parses_linux_cpulist_ranges_and_rejects_malformed() {
        assert_eq!(parse_cpu_list("0-3,6,256-258\n").unwrap(), vec![0, 1, 2, 3, 6, 256, 257, 258]);
        assert_eq!(parse_cpu_list("").unwrap(), Vec::<u32>::new());
        assert!(parse_cpu_list("5-2").is_err(), "reversed range must fail");
        assert!(parse_cpu_list("0,abc").is_err(), "non-numeric token must fail");
    }

    #[test]
    fn hybrid_pe_topology_separates_smt_p_cores_and_e_cores() {
        let t = parse_linux_topology(&cpu_fixture("hybrid_pe"), None).unwrap();
        let cores: Vec<Vec<u32>> = t.cores.iter().map(|c| c.iter().map(|&x| linux_cpu_id(x)).collect()).collect();
        assert_eq!(cores, vec![vec![0, 1], vec![2, 3], vec![4], vec![5], vec![6], vec![7]]);
        assert_eq!(t.l3.len(), 1);
        assert_eq!(t.l3[0].len(), 8);
        // SpreadCores places workers on one thread per physical core first (0, 2, 4, 5, 6, 7), then SMT siblings (1, 3).
        let plan = affinity_plan(Affinity::SpreadCores, 8, &t, 0).unwrap();
        let ids: Vec<u32> = plan.into_iter().map(|c| linux_cpu_id(c.unwrap())).collect();
        assert_eq!(ids, vec![0, 2, 4, 5, 6, 7, 1, 3]);
    }

    #[test]
    fn auto_keeps_a_row_in_one_l3_domain_only_when_the_cpu_has_several_and_the_workers_fit() {
        // 7950X shape in small: two L3 domains (CCDs) of 4 logical CPUs each.
        let c = |n: u8| Cpu { group: 0, number: n };
        let two = Topology {
            cores: (0..4).map(|i| vec![c(i), c(i + 4)]).collect(),
            l3: vec![vec![c(0), c(1), c(4), c(5)], vec![c(2), c(3), c(6), c(7)]],
            ..Default::default()
        };
        assert_eq!(auto_affinity(4, Some(&two), 0).0, Affinity::Auto, "4 workers fit the start CPU's domain");
        assert_eq!(auto_affinity(2, Some(&two), 0).0, Affinity::Auto);
        assert_eq!(auto_affinity(1, Some(&two), 0).0, Affinity::None, "one worker: nothing to keep together, not pinned to CPU 0");
        assert_eq!(auto_affinity(5, Some(&two), 0).0, Affinity::None, "more workers than the domain: the OS places them");
        assert_eq!(auto_affinity(2, Some(&two), 2).0, Affinity::Auto, "the start CPU names the domain");
        let one = Topology { l3: vec![(0..8).map(c).collect()], ..two.clone() };
        assert_eq!(auto_affinity(4, Some(&one), 0).0, Affinity::None, "one L3 domain: nothing to keep apart");
        let unknown = Topology { l3: vec![], ..two.clone() };
        assert_eq!(auto_affinity(4, Some(&unknown), 0).0, Affinity::None, "cache layout not read");
        assert_eq!(auto_affinity(4, None, 0).0, Affinity::None, "no processor layout");
        assert_eq!(auto_affinity(4, Some(&two), 9).0, Affinity::None, "a start CPU in no domain");
        // Every answer says why, for the run record.
        for (n, t) in [(4, Some(&two)), (5, Some(&two)), (4, Some(&one)), (4, None), (1, Some(&two))] {
            assert!(auto_affinity(n, t, 0).1.starts_with("auto: "));
        }
        // The plan stays inside the domain, one worker per physical core before any SMT sibling: domain 0 holds cores
        // (0, 4) and (1, 5), so 2 workers get CPUs 0 and 1 (two cores), not 0 and 4 (one core's two threads).
        let ids = |p: Vec<Option<Cpu>>| p.into_iter().map(|x| x.unwrap().number).collect::<Vec<_>>();
        assert_eq!(ids(auto_plan(2, &two, 0).unwrap()), vec![0, 1]);
        assert_eq!(ids(auto_plan(4, &two, 0).unwrap()), vec![0, 1, 4, 5]);
        assert_eq!(ids(auto_plan(2, &two, 2).unwrap()), vec![2, 3], "the start CPU's domain");
    }

    #[test]
    fn two_ccd_topology_splits_l3_domains_and_keeps_l3_local_inside_ccd() {
        let t = parse_linux_topology(&cpu_fixture("two_ccd"), None).unwrap();
        let cores: Vec<Vec<u32>> = t.cores.iter().map(|c| c.iter().map(|&x| linux_cpu_id(x)).collect()).collect();
        assert_eq!(cores, vec![vec![0, 4], vec![1, 5], vec![2, 6], vec![3, 7]]);
        let l3: Vec<Vec<u32>> = t.l3.iter().map(|d| d.iter().map(|&x| linux_cpu_id(x)).collect()).collect();
        assert_eq!(l3, vec![vec![0, 1, 4, 5], vec![2, 3, 6, 7]]);
        // Starting on CPU 2 (CCD1) stays strictly inside CCD1.
        let plan = affinity_plan(Affinity::L3Local, 4, &t, 2).unwrap();
        let ids: Vec<u32> = plan.into_iter().map(|c| linux_cpu_id(c.unwrap())).collect();
        assert_eq!(ids, vec![2, 3, 6, 7]);
    }

    #[test]
    fn cgroup_restricted_mask_filters_cores_and_l3_domains() {
        // Only CPUs 1, 3, 6, 7 allowed (simulating taskset / cgroup cpuset).
        let t = parse_linux_topology(&cpu_fixture("hybrid_pe"), Some(&[1, 3, 6, 7])).unwrap();
        let cores: Vec<Vec<u32>> = t.cores.iter().map(|c| c.iter().map(|&x| linux_cpu_id(x)).collect()).collect();
        assert_eq!(cores, vec![vec![1], vec![3], vec![6], vec![7]]);
        let l3: Vec<Vec<u32>> = t.l3.iter().map(|d| d.iter().map(|&x| linux_cpu_id(x)).collect()).collect();
        assert_eq!(l3, vec![vec![1, 3, 6, 7]]);
        // Start on CPU 0 (disallowed by cgroup) is refused; start on CPU 1 succeeds.
        assert!(affinity_plan(Affinity::SpreadCores, 4, &t, 0).is_err());
        let plan = affinity_plan(Affinity::SpreadCores, 4, &t, 1).unwrap();
        let ids: Vec<u32> = plan.into_iter().map(|c| linux_cpu_id(c.unwrap())).collect();
        assert_eq!(ids, vec![1, 3, 6, 7]);
    }

    #[test]
    fn topology_handles_cpus_above_255_without_u8_truncation() {
        let t = parse_linux_topology(&cpu_fixture("gt255"), None).unwrap();
        let cores: Vec<Vec<u32>> = t.cores.iter().map(|c| c.iter().map(|&x| linux_cpu_id(x)).collect()).collect();
        assert_eq!(cores, vec![vec![0, 256], vec![255, 257], vec![300]]);
        let l3: Vec<Vec<u32>> = t.l3.iter().map(|d| d.iter().map(|&x| linux_cpu_id(x)).collect()).collect();
        assert_eq!(l3, vec![vec![0, 256], vec![255, 257, 300]]);
        // No collision between CPU 0 and CPU 256!
        assert_ne!(cpu_from_linux_id(0), cpu_from_linux_id(256));
        assert_eq!(linux_cpu_id(cpu_from_linux_id(300)), 300);
        let plan = affinity_plan_linux(Affinity::L3Local, 3, &t, 255).unwrap();
        let ids: Vec<u32> = plan.into_iter().map(|c| linux_cpu_id(c.unwrap())).collect();
        assert_eq!(ids, vec![255, 257, 300]);
    }

    #[test]
    fn auto_workers_uses_physical_cores_even_at_low_oio() {
        assert_eq!(resolve_auto_workers(1, 16), (16, 1));
        assert_eq!(resolve_auto_workers(16, 16), (16, 1));
        assert_eq!(resolve_auto_workers(17, 16), (16, 2));
        assert_eq!(resolve_auto_workers(256, 16), (16, 16));
        assert_eq!(resolve_auto_workers(0, 0), (1, 1));
        assert!(physical_core_count() >= 1);
    }
}
